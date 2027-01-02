//! `&dc2` per unit: the session is cut into units, each unit runs the one `dc2_in` on a scratch
//! session of its own, in parallel across units, and the answers are written back in unit order.
//!
//! **Units.** A unit is one connected component of the gates that `dc2` may touch, in one region
//! tag. The gates it may touch are the AND rows that are not frozen ([`Storage::frozen`]; the
//! gates of an arithmetic or array region and the multiplexer shapes are frozen by the caller
//! before the call). Every other node is a boundary and never inside a unit: an input, an XOR
//! row, a frozen gate, a gate of another tag. An edge is a gate that reads a gate, so two units
//! that only share a leaf are two units. A unit has no size cap: a large component stays one
//! unit (owner decision 2026-12-05; `dc2` has no driver host yet, #1754 revisits it). The units
//! are numbered by their smallest gate id and costed by their gate count.
//!
//! **A unit as a job.** The inputs of the job are the boundary nodes the unit reads (ascending by
//! node id), its outputs the gates of the unit that something outside it reads (a gate of another
//! unit or boundary, an output slot, or a role: [`Storage::pinned`]), in the order the whole
//! session meets them from its output slots (the lowest slot that reads one first), the ones no
//! slot reads after them by node id. The job is an AIG in binary order. It goes through
//! [`open_job`] (the node order of ABC after `read_aiger; strash`, a scratch session owned by the
//! job), [`dc2_in`] unchanged, and [`aig_of`]. A unit that crosses no tag holds one tag, so the
//! scratch session needs none.
//!
//! **Write back.** Serial, in unit order, never in completion order: the gates of the answer are
//! made through the hashed creation of the session in the tag of the unit (`and_prov`; a gate
//! that exists is reused, so an unchanged answer changes nothing), then each output is replaced
//! by its new literal (`Edit::replace`, which moves the roles, redirects every reader, merges
//! what became equal and frees the old cone that nothing reads). A new gate takes the origin of
//! the old output it stands for, or else of the first reader that has one. The write is as large
//! as the answers, never a scan of the design, and it is serial because the hash table and the
//! reader lists are shared; its cost is measured as the serial share of the pass (the page
//! "Bit optimisation"). The last step of the pass, `Edit::cleanup`, is one scan of the ids with
//! one load each. The rules of roles, loops and levels are on `write_back`.
//!
//! **Chunks.** The units are cut into chunks of [`CHUNK_COST`] gates by [`cost_ranges_by`] (never
//! by the thread count): a chunk is extracted from the session as it is after the chunks before
//! it, run in parallel (`try_map_costed`, costliest unit first), and written back in unit order.
//! Every replacement of a write, the cascade's included, is logged and forwarded: a unit that
//! reads a node that a merge replaced reads its replacement, and writes at the replacement of an
//! output. A unit with an input or output that died with no replacement is stale: it is cut out
//! again from the session as it is and run in a later round (`Dc2Stats::retried`).
//!
//! **Cost.** Unit finding is parallel (a union-find with atomics, least id as root, so the units
//! do not depend on the schedule), as are the extraction and the runs. Memory: the threads in
//! flight hold the scratch session and the answer of one unit each (threads times the largest
//! unit, which is the whole bound when one component is the design), plus the job AIGs, the
//! answers and the forwards of one chunk, at most [`CHUNK_COST`] gates each (or one unit). Arrays
//! are the size of the module's own nodes, never of the design when the module is a part of it.
//! The result is the same at any thread count: the units, the chunks and the order of the write
//! back are functions of the session.
//!
//! **Against the whole session.** The serial reference is `dc2_in` on the whole session
//! ([`crate::dar::dc2_in`]); a unit is not that network node for node, for two reasons. The
//! required level that `update_level` reads is relative to the global maximum level of the
//! network (`level_max`), and a unit has the maximum level of its own job. The cut signature
//! (`sign_of` in `dar_cut.rs`) is the bit `abc_id & 31` of a leaf, and the cuts that share more
//! than four bits are refused before `find_free`, so the object numbers of the job decide which
//! cuts are kept. The result is the answer of `dc2_in` on the job of each unit, made in the
//! session by the hashed creation. That is exactly the answer wherever no gate of the session
//! is found that the answer did not make and no cascade merges: an answer gate that hash-hits an
//! old gate and the cascade of a replacement that merges gates that became equal can leave the
//! session with fewer gates than the answer (`Dc2Stats::cascade_merges`), and an output whose new
//! literal is dead (`Dc2Stats::outputs_dead`) or may read a changed output
//! (`Dc2Stats::outputs_loop_guarded`) keeps its old cone; an output that a cascade merged into the
//! node the answer names is written already (`Dc2Stats::outputs_already_written`).
//!
//! **Retry rounds.** Each round writes at least one unit (the first unit of a round is cut out
//! of the session as it is), so the loop ends. A round runs again only the units made stale by
//! the writes of the round before. In the worst case, a chain of units in which each write kills
//! an input of the next, a round writes one unit and the work is quadratic in the chain; the
//! measurement reports `Dc2Stats::retried` against `Dc2Stats::units`.

#![allow(
    clippy::cast_possible_truncation,
    reason = "node ids, gate counts and variable numbers are u32 by the contract of `Storage` and of the AIGER model"
)]

use std::collections::BTreeMap;
use std::sync::atomic::AtomicU32;

use craft_aiger::{Aig, AigAnd};
use craft_api::diag::Diagnostic;
use craft_kernel::union_find::{find, union};
use craft_kernel::{Job, compact, cost_ranges_by, map_range, sort_by_key, try_map_costed};

use crate::algo::{AigOps, Edit};
use crate::dar::{Dc2Params, dc2_in};
use crate::dec::may_take_over;
use crate::network::{LocalLit, Reader};
use crate::plain::{ReadFaults, aig_of, open_job};
use crate::storage::{Prov, Storage};

/// The cost of a chunk of units, in gates. Units are cut into chunks by their gate count only, so
/// the chunks, and with them the result, are the same at any thread count. A chunk holds enough
/// work for a pool of 16 threads to get tasks of the size of `craft_kernel::TASK_COST` and bounds the
/// answers held at once.
pub const CHUNK_COST: u64 = 1 << 18;

/// Why the pass stopped.
#[derive(Clone, Debug)]
pub enum Dc2Error {
    /// The job of the caller was cancelled or went over its budget.
    Job(Diagnostic),
    /// A unit could not be run: the number of the unit and the step that failed.
    Unit {
        /// The number of the unit, in unit order.
        unit: u32,
        /// What went wrong.
        message: String,
    },
}

impl std::fmt::Display for Dc2Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Dc2Error::Job(d) => f.write_str(&d.message),
            Dc2Error::Unit { unit, message } => write!(f, "unit {unit}: {message}"),
        }
    }
}

impl std::error::Error for Dc2Error {}

impl From<Diagnostic> for Dc2Error {
    fn from(d: Diagnostic) -> Dc2Error {
        Dc2Error::Job(d)
    }
}

/// What a run did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dc2Stats {
    /// The units found.
    pub units: u32,
    /// The gates in all units.
    pub gates: u64,
    /// The gates of the largest unit (the serial unit of the pass).
    pub largest: u32,
    /// The chunks run.
    pub chunks: u32,
    /// The units written back.
    pub written: u32,
    /// The units that an earlier write made stale and a later round ran again.
    pub retried: u32,
    /// Replacements that the cascades of the writes made beyond the outputs (gates that became
    /// equal and merged).
    pub cascade_merges: u32,
    /// Outputs that an earlier replacement of their write merged into the node the answer names.
    pub outputs_already_written: u32,
    /// Outputs whose new literal an earlier replacement of their write killed: the old cone stays.
    pub outputs_dead: u32,
    /// Outputs kept by the loop guards: merged into another node than the answer names, or a new
    /// literal that may read a changed output.
    pub outputs_loop_guarded: u32,
}

/// The units of a session: the gates of each, ascending, and the unit tag.
struct Units {
    /// All gates, grouped by unit; each unit's gates ascend.
    gates: Vec<u32>,
    /// The start of each unit in `gates`, with one more entry at the end.
    starts: Vec<u32>,
}

impl Units {
    fn len(&self) -> usize {
        self.starts.len() - 1
    }
    fn of(&self, k: usize) -> &[u32] {
        &self.gates[self.starts[k] as usize..self.starts[k + 1] as usize]
    }
}

/// The run of a command on the job of unit `k`: the answer, or `None` to leave the unit as it is.
pub(crate) type UnitFn<'a> = dyn Fn(&Aig, u32) -> Result<Option<Aig>, Dc2Error> + Sync + 'a;

/// What runs on the job of a unit, and which gates the units are made of. The driver (the units,
/// the chunks, the write back and the retry rounds) is the same for every command that works per
/// unit: `dc2` here and the cover and extraction of [`crate::area_extract`].
pub(crate) struct UnitRun<'a> {
    /// Only gates without a region tag are in a unit: a gate with a tag is a boundary.
    pub untagged_only: bool,
    /// The answer of the job of unit `k`, or `None` to leave the unit as it is.
    pub run: &'a UnitFn<'a>,
}

/// The gates a unit may hold: the AND rows that are not frozen, and with `untagged_only` only
/// those without a region tag.
fn touchable<S: Storage>(s: &S, g: u32, untagged_only: bool) -> bool {
    s.is_and(g) && !s.frozen(g) && !(untagged_only && s.tag(g) != 0)
}

/// Finds the units of `s`: connected components of the gates `dc2` may touch, in one tag
/// (`crosses_tags` is a fault of the tests: a component may hold several tags).
fn find_units<S: Storage + Sync>(s: &S, crosses_tags: bool, untagged_only: bool) -> Units {
    let n = s.num_ids() as usize;
    let gates: Vec<u32> = compact(n, |g| touchable(s, g as u32, untagged_only));
    let parent: Vec<AtomicU32> = map_range(n, |i| AtomicU32::new(i as u32));
    let _: Vec<()> = map_range(gates.len(), |k| {
        let g = gates[k];
        if let Some(f) = s.and_fanins(g) {
            for l in f {
                let h = l.node();
                if touchable(s, h, untagged_only) && (crosses_tags || s.tag(h) == s.tag(g)) {
                    union(&parent, g, h);
                }
            }
        }
    });
    let mut keyed: Vec<(u32, u32)> =
        map_range(gates.len(), |k| (find(&parent, gates[k]), gates[k]));
    drop(parent);
    sort_by_key(&mut keyed, |&(root, g)| (root, g));
    let mut starts: Vec<u32> = Vec::new();
    let mut prev = None;
    for (k, &(root, _)) in keyed.iter().enumerate() {
        if prev != Some(root) {
            starts.push(k as u32);
            prev = Some(root);
        }
    }
    starts.push(keyed.len() as u32);
    Units {
        gates: keyed.into_iter().map(|(_, g)| g).collect(),
        starts,
    }
}

/// A unit cut out of the session: the job and what the write back needs.
struct Cut {
    /// The boundary nodes the unit reads, ascending.
    leaves: Vec<u32>,
    /// The outputs of the unit, ascending.
    outs: Vec<u32>,
    /// The job.
    aig: Aig,
    /// The tag of the unit.
    tag: u32,
}

/// The outputs of the unit `live` (ascending): the gates something outside it reads or a role
/// holds, in the order the whole session meets them from its output slots (the lowest slot that
/// reads one first), the ones no slot reads after them, by node id.
fn outputs_of<S: Storage>(s: &S, live: &[u32]) -> Vec<u32> {
    let at = |n: u32| live.binary_search(&n).ok();
    let mut keyed: Vec<(u32, u32)> = live
        .iter()
        .copied()
        .filter(|&g| {
            s.pinned(g)
                || s.fanouts(g).into_iter().any(|r| match r {
                    Reader::Out(_) => true,
                    Reader::Gate(h) => at(h).is_none(),
                })
        })
        .map(|g| {
            let slot = s
                .fanouts(g)
                .into_iter()
                .filter_map(|r| match r {
                    Reader::Out(o) => Some(o.0),
                    Reader::Gate(_) => None,
                })
                .min()
                .unwrap_or(u32::MAX);
            (slot, g)
        })
        .collect();
    keyed.sort_unstable();
    keyed.into_iter().map(|(_, g)| g).collect()
}

/// Cuts unit `gates` (ascending) out of the session as it is now. A gate that died since the
/// units were found is left out. `None` for a unit with no output left.
fn extract<S: Storage>(s: &S, gates: &[u32], untagged_only: bool) -> Option<Cut> {
    let live: Vec<u32> = gates
        .iter()
        .copied()
        .filter(|&g| touchable(s, g, untagged_only))
        .collect();
    let at = |n: u32| live.binary_search(&n).ok();
    let tag = s.tag(*live.first()?);
    let outs = outputs_of(s, &live);
    if outs.is_empty() {
        return None;
    }
    // Depth first from the outputs, children before users; leaves ascending.
    let mut leaves: Vec<u32> = Vec::new();
    let mut seen = vec![false; live.len()];
    let mut order: Vec<usize> = Vec::with_capacity(live.len());
    for &o in &outs {
        let Some(root) = at(o) else { continue };
        if seen[root] {
            continue;
        }
        seen[root] = true;
        let mut stack: Vec<(usize, u8)> = vec![(root, 0)];
        while let Some(&mut (i, ref mut next)) = stack.last_mut() {
            let f = s.and_fanins(live[i]).unwrap_or([LocalLit::FALSE; 2]);
            if *next < 2 {
                let n = f[usize::from(*next)].node();
                *next += 1;
                match at(n) {
                    Some(j) if !seen[j] => {
                        seen[j] = true;
                        stack.push((j, 0));
                    }
                    Some(_) => {}
                    None => {
                        if n != 0 {
                            leaves.push(n);
                        }
                    }
                }
            } else {
                order.push(i);
                stack.pop();
            }
        }
    }
    leaves.sort_unstable();
    leaves.dedup();
    let n_in = leaves.len() as u32;
    let mut var_of = vec![0_u32; live.len()];
    for (k, &i) in order.iter().enumerate() {
        var_of[i] = n_in + 1 + k as u32;
    }
    let lit = |l: LocalLit| -> u32 {
        let n = l.node();
        let var = match at(n) {
            Some(j) => var_of[j],
            None if n == 0 => 0,
            None => 1 + leaves.binary_search(&n).unwrap_or(0) as u32,
        };
        (2 * var) | u32::from(l.is_compl())
    };
    let ands: Vec<AigAnd> = order
        .iter()
        .map(|&i| {
            let f = s.and_fanins(live[i]).unwrap_or([LocalLit::FALSE; 2]);
            let (a, b) = (lit(f[0]), lit(f[1]));
            AigAnd {
                lhs: 2 * var_of[i],
                rhs0: a.max(b),
                rhs1: a.min(b),
            }
        })
        .collect();
    let aig = Aig {
        max_var: n_in + ands.len() as u32,
        inputs: (0..n_in).map(|i| 2 * (1 + i)).collect(),
        outputs: outs
            .iter()
            .map(|&o| 2 * at(o).map_or(0, |j| var_of[j]))
            .collect(),
        ands,
        ..Aig::default()
    };
    Some(Cut {
        leaves,
        outs,
        aig,
        tag,
    })
}

/// The faults a job takes from the session: the one of the decisions the job runs (the unit
/// session is a copy of the module's cone, so the other faults of the session do not apply).
fn job_faults(f: crate::Faults) -> crate::Faults {
    crate::Faults {
        dar_refactor_marks_mffc_only: f.dar_refactor_marks_mffc_only,
        ..crate::Faults::default()
    }
}

/// Runs the one `dc2_in` on the scratch session of a job.
fn run_job(aig: &Aig, params: Dc2Params, k: u32, faults: crate::Faults) -> Result<Aig, Dc2Error> {
    let fail = |step: &str, m: String| Dc2Error::Unit {
        unit: k,
        message: format!("{step}: {m}"),
    };
    let mut net = open_job(aig, job_faults(faults), ReadFaults::default())
        .map_err(|e| fail(e.step, e.message))?;
    dc2_in(&mut net, params);
    aig_of(&net).map_err(|e| fail("answer", e.0))
}

/// `l` followed through the forwards of the nodes that the writes of the chunk replaced.
fn resolve(fwd: &BTreeMap<u32, LocalLit>, mut l: LocalLit) -> LocalLit {
    while let Some(&to) = fwd.get(&l.node()) {
        l = if l.is_compl() {
            LocalLit::from_raw(to.raw() ^ 1)
        } else {
            to
        };
    }
    l
}

/// The inputs (variables `1..=inputs`) that the cone of the literal `lit` of `a` reads.
fn support_of(a: &Aig, lit: u32) -> std::collections::BTreeSet<u32> {
    let n_in = a.inputs.len() as u32;
    let mut seen = std::collections::BTreeSet::new();
    let mut inputs = std::collections::BTreeSet::new();
    let mut stack = vec![lit >> 1];
    while let Some(v) = stack.pop() {
        if v == 0 || !seen.insert(v) {
            continue;
        }
        if v <= n_in {
            inputs.insert(v);
        } else if let Some(g) = a.ands.get((v - n_in - 1) as usize) {
            stack.push(g.rhs0 >> 1);
            stack.push(g.rhs1 >> 1);
        }
    }
    inputs
}

/// The first output of `answer` whose structural support is not a subset of the support that the
/// same output has in `job`, or none (a job that does not match the answer has nothing to check:
/// the hand-made cuts of the tests). The premise of the "No loop" argument of [`write_back`].
fn support_violation(job: &Aig, answer: &Aig) -> Option<usize> {
    if job.outputs.len() != answer.outputs.len() || job.inputs.len() != answer.inputs.len() {
        return None;
    }
    job.outputs
        .iter()
        .zip(&answer.outputs)
        .position(|(&j, &a)| !support_of(answer, a).is_subset(&support_of(job, j)))
}

/// What one write did.
#[derive(Clone, Copy, Debug, Default)]
struct Written {
    /// Outputs replaced.
    replaced: u32,
    /// Replacements that the cascades made beyond the outputs (merges of gates that became equal).
    merged: u32,
    /// Outputs that an earlier replacement of this write merged into the very node the answer
    /// names (`held == new`): written already.
    already: u32,
    /// Outputs whose new literal an earlier replacement of this write killed.
    dead: u32,
    /// Outputs kept for a loop: merged into another node than the answer names, or a new literal
    /// that may read a changed output.
    loop_guarded: u32,
}

/// The literal of `l` (a variable of the answer, with its polarity) in the session.
fn lit_at(v: &[LocalLit], l: u32) -> LocalLit {
    let base = v[(l >> 1) as usize];
    if l & 1 == 1 {
        LocalLit::from_raw(base.raw() ^ 1)
    } else {
        base
    }
}

/// Makes the gates of `answer` in the session through the hashed creation, in the tag of the
/// unit: `lit_of` holds the constant, then the inputs of the job as literals of the session, and
/// gets one literal for each gate of the answer. A gate that exists is found, not made. A gate
/// takes the origin of the old output it stands for (`outs_origin`, one for each output of the
/// answer), else the origin of its first reader.
fn make_answer<S: Storage>(
    s: &mut S,
    lit_of: &mut Vec<LocalLit>,
    answer: &Aig,
    tag: u32,
    outs_origin: &[u32],
) {
    let first_and = lit_of.len();
    let mut origin: Vec<Option<u32>> = vec![None; answer.max_var as usize + 1];
    for (k, &l) in answer.outputs.iter().enumerate() {
        let slot = &mut origin[(l >> 1) as usize];
        if slot.is_none() {
            *slot = Some(outs_origin[k]);
        }
    }
    for (k, a) in answer.ands.iter().enumerate().rev() {
        let o = origin[first_and + k].unwrap_or(0);
        for r in [a.rhs0, a.rhs1] {
            let slot = &mut origin[(r >> 1) as usize];
            if slot.is_none() {
                *slot = Some(o);
            }
        }
    }
    for (k, a) in answer.ands.iter().enumerate() {
        let (x, y) = (lit_at(lit_of, a.rhs0), lit_at(lit_of, a.rhs1));
        let prov = Prov {
            tag,
            origin: origin[first_and + k].unwrap_or(0),
            frozen: 0,
        };
        let l = s.and_prov(x, y, prov);
        lit_of.push(l);
    }
}

/// Writes the answer of one unit into the session. `None` when the unit is stale: an input or an
/// output died in an earlier write and no replacement of the chunk names where it went.
///
/// Every replacement that the writes make, the cascade's included, is in `fwd` (`Aux::replaced`),
/// so an input that a merge killed is read at its replacement, and an output that a merge killed
/// is written at its replacement.
///
/// **The new literal is read again at its turn.** The gates of the answer are made before the
/// first replacement, and a replacement can kill one of them: the cascade merges a gate that
/// became equal to another (the replacement is in `fwd`), and `delete_node` frees a gate that
/// nothing reads any more (nothing logs it). The new literal of an output is resolved through
/// `fwd` and, if its node is dead, the output is skipped and counted: its old cone stays, which
/// is sound.
///
/// **No loop.** The premise is a property of `dc2_in` that this code does not enforce: the
/// structural support of the answer of each output (the inputs its cone reads) is a subset of the
/// support of that output in the job, because rewriting, refactoring and balancing build the new
/// logic of a node over leaves inside its own cone. Debug builds check it for every output
/// (`support_violation`); release builds do not walk the cones. Given the premise, the answer
/// reads the inputs of the job and its own gates, and a gate that the hashed creation finds in
/// the session reads what the same gate of the answer reads, so a new literal cannot read an
/// output through a boundary node that the output feeds. A loop still needs a new literal that
/// reads the output it replaces (through a gate that the hashed creation found), or two outputs
/// whose new literals read each other's old node. Guards, all edit-sized, keep the loop out in
/// release builds:
/// - an output that an earlier replacement of the write merged into another node (`held` is not
///   the output) is not written: `held` already stands for it;
/// - a bit for each variable of the answer says that it is a changed output of the unit or reads
///   one through the answer; an output whose new literal has the bit is not written (its old
///   cone stays). A new literal that reads an unchanged output is no loop and is written.
/// - the output's new literal is not the output itself (`new == o`: nothing to do).
///
/// **Roles.** An output is replaced only by a node that may take over its role
/// ([`may_take_over`], the rule `dc2_in` follows): a frozen node or a node of another tag never
/// takes a pinned output. An output that only a role holds (pinned, no reader) is not replaced:
/// `Edit::replace` leaves a node without readers alone, so its role would stay on the old cone.
/// The old cone is kept deliberately, and the new gates that nothing reads go with the final
/// `cleanup`.
///
/// **Levels.** The writes use `replace(.., false)`: nothing after the pass reads the levels of the
/// session (the next step is `cleanup`, which deletes by readers, and the commit), and keeping
/// them current would walk the whole transitive fanout of each output.
fn write_back<S: Storage>(
    s: &mut S,
    cut: &Cut,
    answer: &Aig,
    fwd: &mut BTreeMap<u32, LocalLit>,
) -> Option<Written> {
    let faults = s.aux().faults;
    // The inputs of the job as they are now.
    let mut lit_of: Vec<LocalLit> = Vec::with_capacity(1 + answer.max_var as usize);
    lit_of.push(LocalLit::FALSE);
    for &n in &cut.leaves {
        let l = resolve(fwd, LocalLit::new(n, false));
        if !s.is_live(l.node()) {
            return None;
        }
        lit_of.push(l);
    }
    // An output that died with no replacement makes the unit stale.
    for &o in &cut.outs {
        if !s.is_live(resolve(fwd, LocalLit::new(o, false)).node()) {
            return None;
        }
    }
    debug_assert!(
        support_violation(&cut.aig, answer).is_none(),
        "the answer of an output reads an input outside the old support of the output"
    );
    let origins: Vec<u32> = cut.outs.iter().map(|&o| s.prov(o).origin).collect();
    make_answer(s, &mut lit_of, answer, cut.tag, &origins);
    // The outputs whose answer is not the old node, and the variables that are or read one.
    let changed: std::collections::BTreeSet<u32> = cut
        .outs
        .iter()
        .zip(&answer.outputs)
        .filter(|&(&o, &l)| lit_at(&lit_of, l) != LocalLit::new(o, false))
        .map(|(&o, _)| o)
        .collect();
    let first_and = 1 + cut.leaves.len();
    let mut reads_changed: Vec<bool> = vec![false; lit_of.len()];
    for (k, a) in answer.ands.iter().enumerate() {
        let v = first_and + k;
        reads_changed[v] = changed.contains(&lit_of[v].node())
            || reads_changed[(a.rhs0 >> 1) as usize]
            || reads_changed[(a.rhs1 >> 1) as usize];
    }
    let mut done = Written::default();
    s.aux_mut().log_replaced = true;
    for (k, &out) in cut.outs.iter().enumerate() {
        // where the output is now: an earlier replacement of this write may have merged it
        let held = resolve(fwd, LocalLit::new(out, false));
        let o = held.node();
        if !s.is_and(o) {
            continue;
        }
        let guards = !faults.dc2_loop_guards_off;
        let var = (answer.outputs[k] >> 1) as usize;
        // the new literal of the node `o`, read again: an earlier replacement of this write may
        // have killed it; the polarity is the old output's in `o`
        let mut new = lit_at(&lit_of, answer.outputs[k]);
        if !faults.dc2_new_not_resolved {
            new = resolve(fwd, new);
        }
        if guards && o != out {
            // merged into another node by an earlier replacement: that node stands for it, and a
            // different answer for it may read it
            if new.node() == o {
                done.already += 1;
            } else {
                done.loop_guarded += 1;
            }
            continue;
        }
        if guards && reads_changed[var] && lit_of[var].node() != out {
            done.loop_guarded += 1;
            continue;
        }
        if !faults.dc2_new_not_resolved && !s.is_live(new.node()) {
            done.dead += 1;
            continue;
        }
        let new = new.not_if(held.is_compl());
        // `replace` leaves a node without readers alone (a role holds it): nothing to write
        if new == LocalLit::new(o, false) || s.num_fanouts(o) == 0 {
            continue;
        }
        if !faults.dc2_ignores_take_over && !may_take_over(&*s, o, new.node()) {
            continue;
        }
        s.replace(o, new, false);
        let log = std::mem::take(&mut s.aux_mut().replaced);
        done.replaced += 1;
        done.merged += u32::try_from(log.len().saturating_sub(1)).unwrap_or(u32::MAX);
        fwd.extend(log);
    }
    s.aux_mut().log_replaced = false;
    let _ = s.take_unhashed();
    Some(done)
}

/// `dc2` on the session `s`, per unit. See the module doc.
///
/// # Errors
/// The error of the job (cancelled, over budget), or the unit that could not be run.
pub fn par_dc2_in<S: Storage + Sync>(
    s: &mut S,
    params: Dc2Params,
    job: &Job,
) -> Result<Dc2Stats, Dc2Error> {
    par_dc2_with(s, params, job, CHUNK_COST)
}

/// [`par_dc2_in`] with the cost of a chunk given: a test sets it small to cut a small module into
/// several chunks. Not a knob.
///
/// # Errors
/// As [`par_dc2_in`].
pub fn par_dc2_with<S: Storage + Sync>(
    s: &mut S,
    params: Dc2Params,
    job: &Job,
    chunk_cost: u64,
) -> Result<Dc2Stats, Dc2Error> {
    let faults = s.aux().faults;
    let run = |aig: &Aig, k: u32| run_job(aig, params, k, faults).map(Some);
    let unit = UnitRun {
        untagged_only: false,
        run: &run,
    };
    par_units_with(s, &unit, job, chunk_cost)
}

/// The driver of a command that works per unit: the units of `unit`, cut into chunks of
/// `chunk_cost` gates, each run by `unit.run` in parallel and written back in unit order. See the
/// module doc.
///
/// # Errors
/// The error of the job (cancelled, over budget), or the unit that could not be run.
pub(crate) fn par_units_with<S: Storage + Sync>(
    s: &mut S,
    unit: &UnitRun<'_>,
    job: &Job,
    chunk_cost: u64,
) -> Result<Dc2Stats, Dc2Error> {
    let faults = s.aux().faults;
    // `Abc_AigCleanup`: what nothing reads goes, so every gate of a unit leads to an output.
    s.cleanup();
    let units = find_units(&*s, faults.dc2_unit_crosses_tag, unit.untagged_only);
    let mut stats = Dc2Stats {
        units: units.len() as u32,
        gates: units.gates.len() as u64,
        ..Dc2Stats::default()
    };
    if units.len() == 0 {
        return Ok(stats);
    }
    stats.largest = (0..units.len())
        .map(|k| units.of(k).len() as u32)
        .max()
        .unwrap_or(0);
    // A unit that an earlier write of its chunk made stale (an input or output killed by a merge
    // that no replacement names) is cut out again from the session as it is and run in a later
    // round, in unit order. The first unit of a round always writes (nothing before it in the
    // round has changed the session), so every round writes at least one unit and the loop ends.
    let mut todo: Vec<usize> = (0..units.len()).collect();
    loop {
        let stale = run_round(s, &units, &todo, unit, job, chunk_cost, &mut stats)?;
        if stale.is_empty() || faults.dc2_stale_not_retried {
            break;
        }
        debug_assert!(stale.len() < todo.len(), "a round wrote no unit");
        stats.retried += stale.len() as u32;
        todo = stale;
    }
    s.cleanup();
    Ok(stats)
}

/// One round over the units `ids` (ascending): chunks by cost, each cut out of the session as the
/// chunks before it left it, run in parallel and written back in unit order. The units that were
/// stale at their write are returned, in order.
fn run_round<S: Storage + Sync>(
    s: &mut S,
    units: &Units,
    ids: &[usize],
    unit: &UnitRun<'_>,
    job: &Job,
    chunk_cost: u64,
    stats: &mut Dc2Stats,
) -> Result<Vec<usize>, Dc2Error> {
    let faults = s.aux().faults;
    let mut prefix: Vec<u32> = Vec::with_capacity(ids.len() + 1);
    prefix.push(0);
    for &k in ids {
        let last = prefix.last().copied().unwrap_or(0);
        prefix.push(last + units.of(k).len() as u32);
    }
    let mut stale: Vec<usize> = Vec::new();
    for range in cost_ranges_by(&prefix, chunk_cost) {
        job.check()?;
        stats.chunks += 1;
        let chunk = &ids[range];
        // extract and run, in parallel, costliest unit first
        let cuts: Vec<Option<Cut>> = {
            let view = &*s;
            map_range(chunk.len(), |i| {
                extract(view, units.of(chunk[i]), unit.untagged_only)
            })
        };
        let work: Vec<(usize, &Cut)> = cuts
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.as_ref().map(|c| (chunk[i], c)))
            .collect();
        let answers = try_map_costed(
            &work,
            |&(_, c)| c.aig.ands.len() as u64,
            |_, &(k, c)| {
                job.check()?;
                Ok((unit.run)(&c.aig, k as u32))
            },
        )?;
        // write back in unit order (the fault: in the order of their size, as small ones finish
        // first)
        let mut order: Vec<usize> = (0..work.len()).collect();
        if faults.dc2_units_completion_order {
            order.sort_by_key(|&i| (work[i].1.aig.ands.len(), i));
        }
        let mut fwd = std::collections::BTreeMap::new();
        let mut late: Vec<usize> = Vec::new();
        for i in order {
            let (k, cut) = work[i];
            let answer = match &answers[i] {
                Ok(Some(a)) => a,
                // the unit stays as it is: nothing to write
                Ok(None) => continue,
                Err(e) => return Err(e.clone()),
            };
            if let Some(w) = write_back(s, cut, answer, &mut fwd) {
                stats.written += 1;
                stats.cascade_merges += w.merged;
                stats.outputs_already_written += w.already;
                stats.outputs_dead += w.dead;
                stats.outputs_loop_guarded += w.loop_guarded;
            } else {
                late.push(k);
            }
        }
        late.sort_unstable();
        stale.extend(late);
    }
    Ok(stale)
}

/// Cuts out the largest unit of `s` and runs `dc2_in` on its job, writing nothing back; gives the
/// answer (`aig_of` of the scratch session). The reference of the tests and the measurement of the
/// serial share (the harness times the call).
///
/// # Errors
/// The unit that could not be run.
#[cfg(feature = "testing")]
pub fn run_largest_unit<S: Storage + Sync>(s: &S, params: Dc2Params) -> Result<Aig, Dc2Error> {
    let units = find_units(s, s.aux().faults.dc2_unit_crosses_tag, false);
    let Some(k) = (0..units.len()).max_by_key(|&k| (units.of(k).len(), std::cmp::Reverse(k)))
    else {
        return Ok(Aig::default());
    };
    match extract(s, units.of(k), false) {
        Some(cut) => run_job(&cut.aig, params, k as u32, s.aux().faults),
        None => Ok(Aig::default()),
    }
}

/// Makes the gates of `answer` in `s` over `inputs` (one literal for each input of the job), in the
/// tag 0, and gives the literal of each output. The hashed creation of the write back, for the
/// tests of the unit computation.
#[cfg(feature = "testing")]
pub fn build_answer<S: Storage>(s: &mut S, inputs: &[LocalLit], answer: &Aig) -> Vec<LocalLit> {
    let mut lit_of = vec![LocalLit::FALSE];
    lit_of.extend_from_slice(inputs);
    let origins = vec![0; answer.outputs.len()];
    make_answer(s, &mut lit_of, answer, 0, &origins);
    answer.outputs.iter().map(|&l| lit_at(&lit_of, l)).collect()
}

#[cfg(test)]
mod tests {
    //! The write back on hand-made sessions and answers (`IncAig`): the cases that the answer of
    //! `dc2_in` does not hand us on purpose, each with the fault that turns its guard off.

    use super::*;
    use crate::inc::IncAig;
    use crate::network::Network;
    use crate::storage::Faults;

    fn lit(a: &mut IncAig, i: u32) -> LocalLit {
        a.input(i)
    }

    /// The cut of a hand-made unit: `leaves` are node numbers of inputs, `outs` gates.
    fn cut(leaves: &[LocalLit], outs: &[LocalLit], answer: Aig) -> (Cut, Aig) {
        let cut = Cut {
            leaves: leaves.iter().map(|l| l.node()).collect(),
            outs: outs.iter().map(|l| l.node()).collect(),
            aig: Aig::default(),
            tag: 0,
        };
        (cut, answer)
    }

    fn and(lhs: u32, a: u32, b: u32) -> AigAnd {
        AigAnd {
            lhs,
            rhs0: a.max(b),
            rhs1: a.min(b),
        }
    }

    /// Every live gate reads live nodes, every output slot reads a live node, and the network
    /// from the outputs has no loop.
    fn consistent(s: &IncAig) -> Result<(), String> {
        for id in 0..s.num_ids() {
            if let Some(f) = s.and_fanins(id) {
                for l in f {
                    if !s.is_live(l.node()) {
                        return Err(format!("gate {id} reads the dead node {}", l.node()));
                    }
                }
            }
        }
        for k in 0..s.num_outputs() {
            if !s.is_live(s.output(k).node()) {
                return Err(format!("output {k} reads a dead node"));
            }
        }
        // iterative depth first search with colours: 1 on the path, 2 done
        let mut colour = vec![0u8; s.num_ids() as usize];
        for k in 0..s.num_outputs() {
            let mut stack = vec![(s.output(k).node(), 0u8)];
            while let Some(&(n, i)) = stack.last() {
                if i == 0 {
                    if colour[n as usize] == 2 {
                        stack.pop();
                        continue;
                    }
                    if colour[n as usize] == 1 {
                        return Err(format!("loop through node {n}"));
                    }
                    colour[n as usize] = 1;
                }
                let kids = s.and_fanins(n).map(|f| [f[0].node(), f[1].node()]);
                match kids {
                    Some(kids) if usize::from(i) < 2 => {
                        if let Some(top) = stack.last_mut() {
                            top.1 += 1;
                        }
                        let c = kids[usize::from(i)];
                        if colour[c as usize] == 1 {
                            return Err(format!("loop through node {c}"));
                        }
                        if colour[c as usize] == 0 {
                            stack.push((c, 0));
                        }
                    }
                    _ => {
                        colour[n as usize] = 2;
                        stack.pop();
                    }
                }
            }
        }
        Ok(())
    }

    fn run(mut s: IncAig, c: &Cut, answer: &Aig, faults: Faults) -> (IncAig, Option<Written>) {
        s.aux_mut().faults = faults;
        let mut fwd = BTreeMap::new();
        let w = write_back(&mut s, c, answer, &mut fwd);
        s.cleanup();
        (s, w)
    }

    fn off(f: fn(&mut Faults)) -> Faults {
        let mut x = Faults::default();
        f(&mut x);
        x
    }

    // ---- the new literal is read again at its turn ----

    /// `o1` is replaced by `N1`; `h0 = o1 & w` becomes `N1 & w`, which is the gate `Q` of the
    /// answer, so the cascade merges `h0` into `Q`. The answer of `o2` is `h0`, now dead.
    fn cascade_case() -> (IncAig, Cut, Aig) {
        let mut a = IncAig::new(5);
        let (p, q, w, r, z) = (
            lit(&mut a, 0),
            lit(&mut a, 1),
            lit(&mut a, 2),
            lit(&mut a, 3),
            lit(&mut a, 4),
        );
        let o1 = a.and(p, q);
        let h0 = a.and(o1, w);
        let o2 = a.and(o1, z);
        let o3 = a.and(r, w);
        for l in [o1, h0, o2, o3] {
            a.add_output(l);
        }
        let answer = Aig {
            max_var: 9,
            inputs: vec![2, 4, 6, 8, 10],
            outputs: vec![16, 14, 18],
            ands: vec![
                and(12, 4, 2),  // M = p & q: the gate o1
                and(14, 12, 6), // H = M & w: the gate h0
                and(16, 8, 2),  // N1 = p & r: new
                and(18, 16, 6), // Q = N1 & w: new
            ],
            ..Aig::default()
        };
        let (c, answer) = cut(&[p, q, w, r, z], &[o1, o2, o3], answer);
        (a, c, answer)
    }

    #[test]
    fn an_output_whose_new_literal_a_cascade_merged_is_written_at_its_replacement() {
        let (a, c, answer) = cascade_case();
        // the guards off: the resolve is the only protection
        let (s, w) = run(
            a.clone(),
            &c,
            &answer,
            off(|f| f.dc2_loop_guards_off = true),
        );
        consistent(&s).unwrap();
        let w = w.unwrap();
        assert_eq!(
            (w.dead, w.loop_guarded, w.already),
            (0, 0, 0),
            "h0 is read at Q"
        );
        // and with the guards on, the output is kept (it reads a changed output)
        let (s, w) = run(a, &c, &answer, Faults::default());
        consistent(&s).unwrap();
        assert!(w.unwrap().loop_guarded >= 1);
    }

    #[test]
    fn the_cascade_case_breaks_the_session_without_the_resolve() {
        let (a, c, answer) = cascade_case();
        let faults = off(|f| {
            f.dc2_loop_guards_off = true;
            f.dc2_new_not_resolved = true;
        });
        let (s, _) = run(a, &c, &answer, faults);
        assert!(consistent(&s).is_err(), "o2 is written at a dead gate");
    }

    /// `o1 = X & w` is replaced by `N1 = p & w`, which does not read `X`, so `delete_node` frees
    /// `X`, and nothing logs it. The answer of `o2` is `X`.
    fn deletion_case() -> (IncAig, Cut, Aig) {
        let mut a = IncAig::new(5);
        let (p, q, w, r, s_) = (
            lit(&mut a, 0),
            lit(&mut a, 1),
            lit(&mut a, 2),
            lit(&mut a, 3),
            lit(&mut a, 4),
        );
        let x = a.and(p, q);
        let o1 = a.and(x, w);
        let o2 = a.and(r, s_);
        a.add_output(o1);
        a.add_output(o2);
        let answer = Aig {
            max_var: 7,
            inputs: vec![2, 4, 6, 8, 10],
            outputs: vec![14, 12],
            ands: vec![
                and(12, 4, 2), // M = p & q: the gate X
                and(14, 6, 2), // N1 = p & w
            ],
            ..Aig::default()
        };
        let (c, answer) = cut(&[p, q, w, r, s_], &[o1, o2], answer);
        (a, c, answer)
    }

    #[test]
    fn an_output_whose_new_literal_a_deletion_freed_keeps_its_cone_and_is_counted() {
        let (a, c, answer) = deletion_case();
        let (s, w) = run(a, &c, &answer, Faults::default());
        consistent(&s).unwrap();
        let w = w.unwrap();
        assert_eq!((w.replaced, w.dead), (1, 1));
    }

    #[test]
    fn the_deletion_case_breaks_the_session_without_the_resolve() {
        let (a, c, answer) = deletion_case();
        let (s, _) = run(a, &c, &answer, off(|f| f.dc2_new_not_resolved = true));
        assert!(consistent(&s).is_err(), "o2 is written at a freed gate");
    }

    // ---- the loop guards ----

    /// `o1` is replaced by `N1`, which makes `o2 = o1 & w` equal to the gate `E = N1 & w`: `o2`
    /// is merged into `E`. The answer of `o2` is `E & z`, which reads `E`.
    fn forwarded_case() -> (IncAig, Cut, Aig) {
        let mut a = IncAig::new(5);
        let (p, q, w, r, z) = (
            lit(&mut a, 0),
            lit(&mut a, 1),
            lit(&mut a, 2),
            lit(&mut a, 3),
            lit(&mut a, 4),
        );
        let n1 = a.and(p, r);
        let e = a.and(n1, w);
        let o1 = a.and(p, q);
        let o2 = a.and(o1, w);
        for l in [o1, o2, e] {
            a.add_output(l);
        }
        let answer = Aig {
            max_var: 8,
            inputs: vec![2, 4, 6, 8, 10],
            outputs: vec![12, 16],
            ands: vec![
                and(12, 8, 2),   // N1 = p & r: the gate n1
                and(14, 12, 6),  // P = N1 & w: the gate e
                and(16, 14, 10), // ZZ = P & z: new, reads e
            ],
            ..Aig::default()
        };
        let (c, answer) = cut(&[p, q, w, r, z], &[o1, o2], answer);
        (a, c, answer)
    }

    #[test]
    fn an_output_that_a_merge_forwarded_is_not_written() {
        let (a, c, answer) = forwarded_case();
        let (s, _) = run(a, &c, &answer, Faults::default());
        consistent(&s).unwrap();
    }

    #[test]
    fn a_forwarded_output_written_over_its_replacement_makes_a_loop_without_the_guard() {
        let (a, c, answer) = forwarded_case();
        let (s, _) = run(a, &c, &answer, off(|f| f.dc2_loop_guards_off = true));
        assert!(
            consistent(&s).is_err(),
            "e is replaced by a gate that reads e"
        );
    }

    /// Two outputs whose new literals read each other's old node: `o1` becomes `o2 & z1` and
    /// `o2` becomes `o1 & z2`.
    fn mutual_case() -> (IncAig, Cut, Aig) {
        let mut a = IncAig::new(6);
        let (x, y, c_, d, z1, z2) = (
            lit(&mut a, 0),
            lit(&mut a, 1),
            lit(&mut a, 2),
            lit(&mut a, 3),
            lit(&mut a, 4),
            lit(&mut a, 5),
        );
        let o1 = a.and(x, y);
        let o2 = a.and(c_, d);
        a.add_output(o1);
        a.add_output(o2);
        let answer = Aig {
            max_var: 10,
            inputs: vec![2, 4, 6, 8, 10, 12],
            outputs: vec![16, 20],
            ands: vec![
                and(14, 8, 6),   // M2 = c & d: the gate o2
                and(16, 14, 10), // N1 = M2 & z1
                and(18, 4, 2),   // M1 = a & b: the gate o1
                and(20, 18, 12), // N2 = M1 & z2
            ],
            ..Aig::default()
        };
        let (c, answer) = cut(&[x, y, c_, d, z1, z2], &[o1, o2], answer);
        (a, c, answer)
    }

    #[test]
    fn two_outputs_that_read_each_other_are_kept() {
        let (a, c, answer) = mutual_case();
        let (s, w) = run(a, &c, &answer, Faults::default());
        consistent(&s).unwrap();
        assert_eq!(w.unwrap().loop_guarded, 2);
    }

    #[test]
    fn two_outputs_that_read_each_other_make_a_loop_without_the_guard() {
        let (a, c, answer) = mutual_case();
        let (s, _) = run(a, &c, &answer, off(|f| f.dc2_loop_guards_off = true));
        assert!(consistent(&s).is_err());
    }

    /// An answer gate that reads an output that stays as it is is no loop: it is written.
    #[test]
    fn a_new_literal_that_reads_an_unchanged_output_is_written() {
        let mut a = IncAig::new(4);
        let (x, y, z, v) = (
            lit(&mut a, 0),
            lit(&mut a, 1),
            lit(&mut a, 2),
            lit(&mut a, 3),
        );
        let o1 = a.and(x, y);
        let o2 = a.and(z, v);
        a.add_output(o1);
        a.add_output(o2);
        let answer = Aig {
            max_var: 7,
            inputs: vec![2, 4, 6, 8],
            outputs: vec![10, 14],
            ands: vec![
                and(10, 4, 2),  // o1 again
                and(12, 10, 6), // o1 & z
                and(14, 12, 8), // (o1 & z) & v: new, reads the unchanged o1
            ],
            ..Aig::default()
        };
        let (c, answer) = cut(&[x, y, z, v], &[o1, o2], answer);
        let (s, w) = run(a, &c, &answer, Faults::default());
        consistent(&s).unwrap();
        assert_eq!((w.unwrap().replaced, 0), (1, 0));
    }

    /// The premise of the loop argument: the unit {o1, g} with a boundary leaf X that reads o1
    /// through logic outside the unit (`X = o1 ^ c`) and feeds `g`. The answer for o1 reads X.
    fn support_case() -> (Aig, Aig) {
        // inputs a, b, X; o1 = a & b; g = o1 & X
        let job = Aig {
            max_var: 5,
            inputs: vec![2, 4, 6],
            outputs: vec![8, 10],
            ands: vec![and(8, 4, 2), and(10, 8, 6)],
            ..Aig::default()
        };
        // the answer for o1 is a & X: it reads X, which reads o1
        let answer = Aig {
            max_var: 5,
            inputs: vec![2, 4, 6],
            outputs: vec![8, 10],
            ands: vec![and(8, 6, 2), and(10, 8, 6)],
            ..Aig::default()
        };
        (job, answer)
    }

    #[test]
    fn an_answer_that_reads_a_boundary_node_outside_the_old_support_is_found() {
        let (job, answer) = support_case();
        assert_eq!(support_violation(&job, &answer), Some(0));
        assert_eq!(support_violation(&job, &job), None);
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "outside the old support")]
    fn the_write_back_asserts_the_support_premise() {
        let (job, answer) = support_case();
        let mut a = IncAig::new(3);
        let (x, y, bx) = (lit(&mut a, 0), lit(&mut a, 1), lit(&mut a, 2));
        let o1 = a.and(x, y);
        let g = a.and(o1, bx);
        a.add_output(o1);
        a.add_output(g);
        let (mut c, answer) = cut(&[x, y, bx], &[o1, g], answer);
        c.aig = job;
        let _ = run(a, &c, &answer, Faults::default());
    }
}
