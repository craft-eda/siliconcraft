//! The exact refinement of the classes of the register correspondence that lost members.
//!
//! A class is registers that the simulation did not tell apart; the registers that never left
//! their reference value are a class too, asserted constant, and what the induction refutes of
//! it is no constant (the drop is exact), so it is refined as a class of equal registers. The
//! induction assumes that all of them are equal and drops the members whose next state
//! differs. A dropped member is not alone: when one member `c0` fires its own enable, the
//! model that refutes `r == c0` is the same for every member that does not fire it, so the
//! class falls apart into several classes that the obligations against `c0` cannot name. This
//! is the refinement of \[@vaneijk00, section IV: the classes are refined by the
//! counterexamples; @mishchenko08, Fig. 3.2, the same with `k = 1`\], in the frame of the step.
//!
//! All the classes that lost members are refined together, in passes that share one hypothesis:
//! the proved relations and the subclasses of every one of those classes, each subclass tied to
//! its first member. A member that reads a register of another lost class is judged under that
//! class's subclasses, so a pair that holds only when a pair of another class holds is found
//! whatever the order of the classes, and the result does not depend on the seed of the
//! simulation that made the classes. The passes repeat until no subclass splits, which takes
//! the dependency depth of the classes.
//!
//! One pass. Once the hypothesis is fixed the members are independent: each member that is not
//! confirmed is asked against the representative of its subclass on a small solver, the cones
//! of the two next-state functions only (as the small frames of `ssw` of ABC), in parallel,
//! merged in member order. An unsatisfiable call, or the same literal for both next states,
//! confirms the member, a call that the conflict budget stops puts it apart, and a model is a
//! witness: an assignment of the leaves of the two cones (a register tied by the hypothesis
//! gives its value to the free register it follows). The witnesses of the pass (at most
//! `MAX_BATCHES` batches; the members of the others are asked again) are replayed on the shared
//! kernel (`sc-sim`, one step of a model that holds the cones of the members only, 16 witnesses
//! of 4 lanes a batch, the leaves that a witness does not fix at fixed random words that differ
//! from lane to lane), which gives the next-state value of every member of the subclasses that
//! have a member that differs; the subclasses are cut after each batch, so one witness splits
//! every subclass whose members it tells apart; members that no witness tells apart stay together. A member that its own witness does not tell from its
//! representative is put apart (the two models of the next state would disagree). The
//! subclasses are then the next hypothesis of the outer loop of `analyse`, which proves them
//! with the base and the induction again; nothing is applied here.
//!
//! Search first (AGENTS.md): `clock_gating/share.rs` refines classes by SAT too, but over the
//! Bit IR cones of enable literals, with its own signatures and a sink-driven sweep; its frame
//! is not the register frame of `SatCkt`, and the sweep of `sc_logic` (fraig) works on a
//! combinational graph with no registers to assume. Both would need the substitution of the
//! relations in the cones, which `Enc` has, so the checks here are on `Enc`, and the replay
//! is `sc_sim::Seq::step` on the model that `sim.rs` already builds.
//!
//! Parallel: the checks of a pass are tasks over all the classes (costed by the registers of the
//! cones), merged in member order, so the result is the same at any thread count. The cones of
//! the members of the initial subclasses are made once, in parallel, with a reverse index from a
//! member to the cones that read it. What a pass does serially is sized by what changed: the
//! members of the subclasses that split or lost a member, the members whose relation changed
//! and their readers, and the members that are asked; a member alone is dropped from the passes.
//! The replay is a call of the kernel (parallel by level) on the model of those cones, built once
//! in one serial pass over the cones, and the registers of that model are filled once a batch.
//!
//! Memory: threads times one small solver; the witnesses of a pass (one for each member that
//! differs, freed at its end, and at most `MAX_BATCHES * 16` replayed); the cones and the reverse
//! index of the members of the initial subclasses; the model of those cones (`Scope::of`) and its
//! values, one word a node, so not the size of the module; one group number a member in the
//! replay.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_kernel::{Job, try_map_costed};
use sc_logic::window::Marks;
use sc_sat::{Budget, Lit as SLit, SatResult, SatSolver};
use sc_sim::{Seq, Values, mix};

use super::base::cone_regs_into;
use super::induct::{Enc, Rel, Witness, roots_of};
use super::model::{Kind, Model};
use super::sim::{CUT_KEY, Scope, seq_in};
use crate::codes::SYN1123;

/// A class of the outer loop: registers in ascending order. A constant class is asserted equal to
/// their reference values; any other class is asserted equal to its first member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Block {
    /// The register indexes.
    pub items: Vec<u32>,
    /// Whether the class is a constant class.
    pub konst: bool,
}

/// The classes that a refinement makes from the lost classes.
#[derive(Debug, Default)]
pub(super) struct Refined {
    /// The new classes of two members or more, each inside one of the old classes.
    pub blocks: Vec<Vec<u32>>,
    /// The members that the budget left open: they are in no class.
    pub apart: Vec<u32>,
    /// Solver calls.
    pub calls: u64,
    /// Conflicts of all calls.
    pub conflicts: u64,
}

/// The relation that `block` assumes of the register `r`: the constant of a constant class, the
/// first member for another.
pub(super) fn assumed(block: &Block, r: u32, reference: &[bool]) -> Rel {
    if block.konst {
        Rel::Const(reference[r as usize])
    } else {
        let rep = block.items[0];
        if rep == r {
            Rel::Keep
        } else {
            Rel::Eq {
                rep,
                inv: reference[r as usize] ^ reference[rep as usize],
            }
        }
    }
}

/// A class that lost members: its registers in ascending order and the key of each in `keys`
/// (members with another key are not equal at the reference point of the base, so they start in
/// other subclasses).
pub(super) struct Class {
    /// The register indexes.
    pub items: Vec<u32>,
    /// The key of each member, in item order.
    pub keys: Vec<Option<u64>>,
}

/// How the sweep runs: the conflict budget of a call, and the faults of the tests that make the
/// replay see nothing and the calls run out of budget.
#[derive(Copy, Clone)]
pub(super) struct Opts {
    /// The conflict budget of one solver call.
    pub budget: Budget,
    /// The replay fixes no leaf, so no witness tells a member from its representative.
    pub blind: bool,
    /// Every call of a check is stopped by its budget.
    pub exhausted: bool,
}

/// Refines all the classes that lost members together, under the proved relations `rel` and one
/// hypothesis: the subclasses of every class. A member of one class that reads a register of
/// another is judged under the subclasses of that other class, never as a free register.
///
/// # Errors
/// The errors of the job, and `SYN1123` when the values of the replay do not fit in memory.
pub(super) fn refine_all(
    m: &Model,
    rel: &[Rel],
    reference: &[bool],
    classes: &[Class],
    (opts, job): (Opts, &Job),
) -> Result<Refined, Diagnostic> {
    let items: Vec<u32> = classes
        .iter()
        .flat_map(|c| c.items.iter().copied())
        .collect();
    let mut by_key: BTreeMap<(usize, Option<u64>), Vec<usize>> = BTreeMap::new();
    let mut at = 0;
    for (c, class) in classes.iter().enumerate() {
        for k in &class.keys {
            by_key.entry((c, *k)).or_default().push(at);
            at += 1;
        }
    }
    let blocks: Vec<Vec<usize>> = by_key.into_values().collect();
    sweep(m, rel, reference, (&items, blocks), (opts, job))
}

/// What one check of a member found.
enum Verdict {
    /// The next states are equal under the hypothesis.
    Equal,
    /// They differ: the leaves of a model.
    Differ(Witness),
    /// The budget stopped the call.
    Open,
}

/// The members that one solver holds: the cones of the representative once and of each member in
/// turn, which share most of their gates by the structural hashing of the encoder. Our own
/// value: a chunk is a small solver, so a call costs the size of a few cones and not of the
/// class, and the clauses that one call learns serve the next.
const MEMBERS_PER_SOLVER: usize = 16;

/// The members of one chunk against their representative `p` on one small solver: the cones of
/// the next-state functions under the hypothesis `rel_h`. One verdict for each member, with the
/// calls and conflicts it took.
fn check(
    m: &Model,
    rel_h: &[Rel],
    (members, p): (&[u32], u32),
    reference: &[bool],
    (budget, exhausted): (Budget, bool),
    job: &Job,
) -> Result<Vec<(Verdict, u64, u64)>, Diagnostic> {
    let mut e = Enc::new(m, rel_h);
    let np = e.next(p as usize);
    let mut seen = Marks::new();
    let rep_leaves = cone_leaves(m, p as usize, rel_h, &mut seen);
    let mut out = Vec::with_capacity(members.len());
    for &d in members {
        job.check()?;
        let nd = e.next(d as usize);
        let x = e.ckt.xor(nd, np);
        // The values are compared against the reference values: they differ when `x` differs
        // from the difference of the references.
        let viol: SLit = if reference[d as usize] ^ reference[p as usize] {
            !x
        } else {
            x
        };
        // The same literal for both next states (the cones are one function, up to the
        // structural hashing of the encoder): equal, with no call.
        if viol == !e.ckt.tru {
            out.push((Verdict::Equal, 0, 0));
            continue;
        }
        if exhausted {
            out.push((Verdict::Open, 1, 0));
            continue;
        }
        let before = e.ckt.s.stats().conflicts;
        let res = e.ckt.s.solve(&[viol], budget, job)?;
        let used = e.ckt.s.stats().conflicts - before;
        let v = match res {
            SatResult::Unsat(_) => Verdict::Equal,
            SatResult::Sat(model) => {
                // The leaves of the two cones only: the solver holds the cones of the other
                // members of the chunk too, and its values for those are not a choice of this
                // witness.
                let mut w = e.witness(&model);
                let mine = cone_leaves(m, d as usize, rel_h, &mut seen);
                let keep = |k: &Leaf| mine.contains(k) || rep_leaves.contains(k);
                w.free.retain(|&(key, _)| keep(&Leaf::Free(key)));
                w.regs.retain(|&(r, _)| keep(&Leaf::Reg(r)));
                Verdict::Differ(w)
            }
            SatResult::Exhausted => Verdict::Open,
        };
        out.push((v, 1, used));
    }
    Ok(out)
}

/// A leaf of a cone: a free source (by its key in the kernel model) or a register.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Leaf {
    Free(u64),
    Reg(u32),
}

/// The leaves that the next-state function of `r` reads, sorted.
fn cone_leaves(m: &Model, r: usize, rel_h: &[Rel], seen: &mut Marks) -> BTreeSet<Leaf> {
    seen.next();
    let mut out = BTreeSet::new();
    // A register that the hypothesis ties to another is its free register, the one that a
    // witness gives a value to; a tied constant is no leaf.
    let free_of = |mut cur: usize| loop {
        match rel_h[cur] {
            Rel::Keep => break Some(u32::try_from(cur).unwrap_or(u32::MAX)),
            Rel::Const(_) => break None,
            Rel::Eq { rep, .. } => cur = rep as usize,
        }
    };
    out.extend(free_of(r).map(Leaf::Reg));
    let mut stack: Vec<usize> = roots_of(m, r).collect();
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
            }
            Kind::Free => {
                out.insert(Leaf::Free(k as u64));
            }
            Kind::Reg => {
                let reg = m.reg_of[k];
                let g = &m.regs[reg as usize];
                if g.cut {
                    out.insert(Leaf::Free(k as u64 | CUT_KEY));
                } else {
                    out.extend(free_of(reg as usize).map(Leaf::Reg));
                    if let Some(c) = g.asynch {
                        stack.push(c.0.node());
                    }
                }
            }
            Kind::Const => {}
        }
    }
    out
}

/// The members that one cone reads and its size, for the order of the checks.
#[derive(Default)]
struct Cone {
    /// The positions of the members of the class that the cone reads.
    reads: Vec<usize>,
    /// The registers that it reads, members or not.
    size: u64,
}

/// The members whose cones one task makes. Our own value.
const CONES_PER_TASK: usize = 8;

/// The cones of the members `active` (positions), in parallel, as a vector by position (the other
/// positions hold an empty cone: a member alone is never checked).
fn make_cones(m: &Model, items: &[u32], active: &[usize]) -> Result<Vec<Cone>, Diagnostic> {
    let mut by_reg: Vec<(u32, usize)> = active.iter().map(|&x| (items[x], x)).collect();
    by_reg.sort_unstable();
    let by_reg = &by_reg;
    let chunks: Vec<&[usize]> = active.chunks(CONES_PER_TASK).collect();
    let done = try_map_costed(
        &chunks,
        |c| c.len() as u64,
        |_, c| {
            let mut seen = Marks::new();
            let mut regs = Vec::new();
            Ok(c.iter()
                .map(|&x| {
                    cone_regs_into(m, items[x] as usize, &mut seen, &mut regs);
                    let reads = regs
                        .iter()
                        .filter_map(|y| {
                            by_reg
                                .binary_search_by_key(y, |e| e.0)
                                .ok()
                                .map(|i| by_reg[i].1)
                        })
                        .collect();
                    Cone {
                        reads,
                        size: regs.len() as u64,
                    }
                })
                .collect::<Vec<Cone>>())
        },
    )?;
    let mut cones: Vec<Cone> = (0..items.len()).map(|_| Cone::default()).collect();
    for (c, made) in chunks.iter().zip(done) {
        for (&x, cone) in c.iter().zip(made) {
            cones[x] = cone;
        }
    }
    Ok(cones)
}

/// The block of a member that is in none.
const NONE: u32 = u32::MAX;

/// The most batches of witnesses that one pass replays (16 witnesses a batch); the members of the
/// others are asked again by the next pass. Our own value, a bound on the work of a pass.
const MAX_BATCHES: usize = 1024;

/// The subclasses of two members or more, by position; a member in none holds its proved
/// relation. The first member of a subclass is its representative.
struct Parts {
    blocks: Vec<Vec<usize>>,
    /// The block of each member, `NONE` for a member in none.
    blk_of: Vec<u32>,
    /// The blocks that changed since the relations were last assumed.
    touched: BTreeSet<usize>,
    /// The members that left a subclass since then.
    left: Vec<usize>,
}

impl Parts {
    fn new(members: usize, blocks: Vec<Vec<usize>>) -> Parts {
        let mut p = Parts {
            blocks: Vec::new(),
            blk_of: vec![NONE; members],
            touched: BTreeSet::new(),
            left: Vec::new(),
        };
        for blk in blocks {
            p.push(blk);
        }
        p
    }

    /// A new subclass, if it has two members or more.
    fn push(&mut self, blk: Vec<usize>) {
        if blk.len() < 2 {
            self.left.extend(blk);
            return;
        }
        let b = self.blocks.len();
        for &x in &blk {
            self.blk_of[x] = b as u32;
        }
        self.touched.insert(b);
        self.blocks.push(blk);
    }

    /// Replaces the members of block `b`: the block of two or more keeps its number, else its
    /// members are in none.
    fn set(&mut self, b: usize, blk: Vec<usize>) {
        for &x in &self.blocks[b] {
            self.blk_of[x] = NONE;
        }
        self.touched.insert(b);
        if blk.len() >= 2 {
            for &x in &blk {
                self.blk_of[x] = b as u32;
            }
            self.blocks[b] = blk;
        } else {
            self.left.extend(blk);
            self.blocks[b] = Vec::new();
        }
    }

    /// The members that left a subclass by `drop`.
    fn remove(&mut self, drop: &[usize], gone: &mut [bool]) {
        let mut shrunk: BTreeSet<usize> = BTreeSet::new();
        for &d in drop {
            gone[d] = true;
            if self.blk_of[d] != NONE {
                shrunk.insert(self.blk_of[d] as usize);
            }
        }
        for b in shrunk {
            let keep: Vec<usize> = self.blocks[b]
                .iter()
                .copied()
                .filter(|&x| !gone[x])
                .collect();
            let lost: Vec<usize> = self.blocks[b]
                .iter()
                .copied()
                .filter(|&x| gone[x])
                .collect();
            self.set(b, keep);
            self.left.extend(lost);
        }
        for &d in drop {
            gone[d] = false;
        }
    }

    /// The representative of the subclass of `x`.
    fn rep_of(&self, x: usize) -> Option<usize> {
        match self.blk_of[x] {
            NONE => None,
            b => self.blocks[b as usize].first().copied(),
        }
    }
}

/// Sets the relation that the subclasses assume of the members of the touched blocks and of the
/// members that left one (their proved relation), in `rel_h`; the members whose relation changed.
fn assume(
    parts: &mut Parts,
    (items, reference, rel): (&[u32], &[bool], &[Rel]),
    rel_h: &mut [Rel],
) -> Vec<usize> {
    let mut changed = Vec::new();
    let touched = std::mem::take(&mut parts.touched);
    for &b in &touched {
        let blk = &parts.blocks[b];
        let Some(&first) = blk.first() else { continue };
        let rep = items[first];
        for &x in blk {
            let r = items[x];
            let new = if x == first {
                Rel::Keep
            } else {
                Rel::Eq {
                    rep,
                    inv: reference[r as usize] ^ reference[rep as usize],
                }
            };
            if rel_h[r as usize] != new {
                rel_h[r as usize] = new;
                changed.push(x);
            }
        }
    }
    for x in std::mem::take(&mut parts.left) {
        let r = items[x] as usize;
        if rel_h[r] != rel[r] {
            rel_h[r] = rel[r];
            changed.push(x);
        }
    }
    changed
}

/// The sweep: passes over the subclasses of all the classes until none changes.
///
/// What is serial in a pass is sized by what changed: the members of the subclasses that split or
/// lost a member, the members whose relation changed and the members that read them (a reverse
/// index made once), and the members that are asked. The members of the initial subclasses are
/// the work of the whole sweep: their cones are made once, in parallel.
fn sweep(
    m: &Model,
    rel: &[Rel],
    reference: &[bool],
    (items, blocks): (&[u32], Vec<Vec<usize>>),
    (opts, job): (Opts, &Job),
) -> Result<Refined, Diagnostic> {
    let budget = opts.budget;
    let mut out = Refined::default();
    let mut apart: Vec<usize> = Vec::new();
    let mut parts = Parts::new(items.len(), blocks);
    let first: Vec<usize> = (0..items.len())
        .filter(|&x| parts.blk_of[x] != NONE)
        .collect();
    let cones = make_cones(m, items, &first)?;
    // For each member, the members whose cone reads it: a confirmation holds while the relations
    // of the member, of its representative and of what their cones read are the same.
    let mut readers: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &x in &first {
        for &y in &cones[x].reads {
            readers.entry(y).or_default().push(x);
        }
    }
    let mut rel_h = rel.to_vec();
    let mut confirmed: Vec<Option<usize>> = vec![None; items.len()];
    let mut gone = vec![false; items.len()];
    let mut model: Option<Replay> = None;
    loop {
        let touched: Vec<usize> = parts.touched.iter().copied().collect();
        let changed = assume(&mut parts, (items, reference, rel), &mut rel_h);
        let mut dirty: BTreeSet<usize> = BTreeSet::new();
        for &x in &changed {
            dirty.insert(x);
            dirty.extend(readers.get(&x).into_iter().flatten().copied());
        }
        let tasks = pending_chunks(&parts, &touched, (&dirty, &confirmed));
        if tasks.is_empty() {
            break;
        }
        let chunks = try_map_costed(
            &tasks,
            |(b, c)| {
                let rep = parts.blocks[*b][0];
                cones[rep].size + c.iter().map(|&d| cones[d].size).sum::<u64>() + 1
            },
            |_, (b, c)| {
                let child = job.child(None);
                let regs: Vec<u32> = c.iter().map(|&d| items[d]).collect();
                check(
                    m,
                    &rel_h,
                    (&regs, items[parts.blocks[*b][0]]),
                    reference,
                    (budget, opts.exhausted),
                    &child,
                )
            },
        )?;
        let verdicts = tasks
            .iter()
            .zip(chunks)
            .flat_map(|((b, c), v)| c.iter().map(|&d| (*b, d)).zip(v).collect::<Vec<_>>());
        let mut found = Found::default();
        for ((b, d), (v, calls, conflicts)) in verdicts {
            out.calls += calls;
            out.conflicts += conflicts;
            found.take(parts.blocks[b][0], (b, d), v, &mut confirmed);
        }
        let Found {
            mut witnesses,
            mut differ,
            open,
        } = found;
        // The members that the budget left open are in no class.
        parts.remove(&open, &mut gone);
        apart.extend(open);
        // The witnesses of the batches that this pass replays; the other members that differ are
        // asked again.
        let cap = MAX_BATCHES * WITNESSES_PER_BATCH;
        if witnesses.len() > cap {
            for &(b, _) in &differ[cap..] {
                parts.touched.insert(b);
            }
            witnesses.truncate(cap);
            differ.truncate(cap);
        }
        if !witnesses.is_empty() {
            cut(
                (m, &rel_h, (items, reference)),
                (&mut parts, &mut model),
                (&differ, &witnesses, opts.blind),
                (&mut apart, &mut gone),
            )?;
        }
    }
    let blocks: Vec<Vec<usize>> = parts.blocks.into_iter().filter(|b| b.len() >= 2).collect();
    finish(&mut out, blocks, apart, items);
    Ok(out)
}

/// Cuts the subclasses of the members that differ by the replay of the witnesses, and puts apart
/// a member that its own witness does not tell from its representative (the two encodings of the
/// next state disagree).
fn cut(
    (m, rel_h, (items, reference)): (&Model, &[Rel], (&[u32], &[bool])),
    (parts, model): (&mut Parts, &mut Option<Replay>),
    (differ, witnesses, blind): (&[(usize, usize)], &[Witness], bool),
    (apart, gone): (&mut Vec<usize>, &mut [bool]),
) -> Result<(), Diagnostic> {
    let blocks: BTreeSet<usize> = differ
        .iter()
        .map(|&(b, _)| b)
        .filter(|&b| parts.blocks[b].len() >= 2)
        .collect();
    let at: Vec<(usize, u32)> = blocks
        .iter()
        .flat_map(|&b| parts.blocks[b].iter().map(move |&x| (x, b as u32)))
        .collect();
    let group: Vec<u32> = if blind {
        at.iter().map(|a| a.1).collect()
    } else {
        let rm = match model {
            Some(rm) => rm,
            none => {
                let regs: Vec<u32> = (0..items.len())
                    .filter(|&x| parts.blk_of[x] != NONE)
                    .map(|x| items[x])
                    .collect();
                none.insert(Replay::new(m, &regs)?)
            }
        };
        replay(rm, rel_h, (items, reference), &at, witnesses)
    };
    let of: BTreeMap<usize, u32> = at.iter().map(|a| a.0).zip(group).collect();
    let mut stuck: Vec<usize> = Vec::new();
    for &(b, d) in differ {
        let rep = parts.blocks[b].first().and_then(|r| of.get(r));
        if rep.is_some() && rep == of.get(&d) && !stuck.contains(&d) {
            stuck.push(d);
        }
    }
    apart.extend(stuck.iter().copied());
    parts.remove(&stuck, gone);
    for b in blocks {
        let members = parts.blocks[b].clone();
        let mut groups: Vec<(u32, Vec<usize>)> = Vec::new();
        let mut at_group: BTreeMap<u32, usize> = BTreeMap::new();
        for x in members {
            let Some(&g) = of.get(&x) else { continue };
            let i = *at_group.entry(g).or_insert_with(|| {
                groups.push((g, Vec::new()));
                groups.len() - 1
            });
            groups[i].1.push(x);
        }
        let mut groups = groups.into_iter().map(|g| g.1);
        if let Some(head) = groups.next() {
            parts.set(b, head);
        }
        for g in groups {
            parts.push(g);
        }
    }
    Ok(())
}

/// The classes of the result: the subclasses of two members or more, and the members put apart.
fn finish(out: &mut Refined, blocks: Vec<Vec<usize>>, apart: Vec<usize>, items: &[u32]) {
    out.blocks = blocks
        .into_iter()
        .filter(|blk| blk.len() >= 2)
        .map(|blk| blk.iter().map(|&x| items[x]).collect())
        .collect();
    out.apart = apart.into_iter().map(|x| items[x]).collect();
    out.apart.sort_unstable();
}

/// The tasks of a pass, in chunks of a subclass: the members of the touched subclasses and the
/// members whose relation, or whose cone's, changed, that are not confirmed against their
/// representative with nothing they read changed since.
fn pending_chunks(
    parts: &Parts,
    touched: &[usize],
    (dirty, confirmed): (&BTreeSet<usize>, &[Option<usize>]),
) -> Vec<(usize, Vec<usize>)> {
    let mut cand: BTreeSet<usize> = BTreeSet::new();
    for &b in touched {
        cand.extend(parts.blocks[b].iter().copied());
    }
    for &x in dirty {
        match parts.blk_of[x] {
            NONE => {}
            b if parts.blocks[b as usize][0] == x => {
                cand.extend(parts.blocks[b as usize].iter().copied());
            }
            _ => {
                cand.insert(x);
            }
        }
    }
    let mut by_block: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for d in cand {
        let Some(p) = parts.rep_of(d) else { continue };
        if d != p && !(confirmed[d] == Some(p) && !dirty.contains(&d) && !dirty.contains(&p)) {
            by_block.entry(parts.blk_of[d]).or_default().push(d);
        }
    }
    let mut tasks = Vec::new();
    for (b, pending) in by_block {
        for c in pending.chunks(MEMBERS_PER_SOLVER) {
            tasks.push((b as usize, c.to_vec()));
        }
    }
    tasks
}

/// What the checks of a pass found, in member order.
#[derive(Default)]
struct Found {
    witnesses: Vec<Witness>,
    differ: Vec<(usize, usize)>,
    open: Vec<usize>,
}

impl Found {
    fn take(
        &mut self,
        rep: usize,
        (b, d): (usize, usize),
        v: Verdict,
        confirmed: &mut [Option<usize>],
    ) {
        match v {
            Verdict::Equal => confirmed[d] = Some(rep),
            Verdict::Differ(w) => {
                self.witnesses.push(w);
                self.differ.push((b, d));
                confirmed[d] = None;
            }
            Verdict::Open => {
                confirmed[d] = None;
                self.open.push(d);
            }
        }
    }
}

/// The witnesses that one batch of the replay holds.
const WITNESSES_PER_BATCH: usize = 16;

/// The lanes that one witness gets in the replay: the leaves it fixes are the same in each, the
/// others differ from lane to lane. Our own value.
const VARIANTS: usize = 4;

/// Cuts the subclasses of `at` (position, subclass) by the value of the next state of every
/// member under every witness, 64 lanes to a word: the values that a witness fixes are its own,
/// the others fixed random words, the registers tied by `rel_h` follow their representative. The
/// result is a group number for each member of `at`: the members of one group have the same
/// values in every lane. The groups are cut after each batch, so a member holds one number and
/// the batch in hand, not a word for each batch. The kernel model holds the cones of the members
/// only (`Scope::of`), and the values are those of that model, so the memory is the cones and
/// not the module.
fn replay(
    model: &mut Replay,
    rel_h: &[Rel],
    (items, reference): (&[u32], &[bool]),
    at: &[(usize, u32)],
    witnesses: &[Witness],
) -> Vec<u32> {
    let Replay {
        scope,
        seq,
        values,
        input_of,
    } = model;
    let values = &mut *values;
    let local = scope.regs();
    // The register that each register of the model follows through the relations, and whether it
    // is complemented; a constant follows no register. Fixed for the call.
    let tie: Vec<Tie> = local
        .iter()
        .map(|&r| {
            let (mut cur, mut flip) = (r as usize, false);
            loop {
                match rel_h[cur] {
                    Rel::Keep => break Tie::Reg(cur as u32, flip),
                    Rel::Const(v) => break Tie::Const(v ^ flip),
                    Rel::Eq { rep, inv } => {
                        cur = rep as usize;
                        flip ^= inv;
                    }
                }
            }
        })
        .collect();
    let slots: Vec<usize> = at.iter().map(|a| scope.slot(items[a.0])).collect();
    let mut group: Vec<u32> = at.iter().map(|a| a.1).collect();
    let mut inputs = vec![0u64; seq.inputs().len()];
    let mut state = vec![0u64; local.len()];
    for (batch, chunk) in witnesses.chunks(WITNESSES_PER_BATCH).enumerate() {
        let salt = mix(batch as u64 ^ 0x05EE_D0FC_1A55);
        for (word, x) in inputs.iter_mut().zip(seq.inputs()) {
            *word = mix(salt ^ x.key.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        }
        // The registers that a witness fixes: the lanes it sets to one and to zero.
        let mut fixed: BTreeMap<u32, (u64, u64)> = BTreeMap::new();
        for (lane, w) in chunk.iter().enumerate() {
            let bit = ((1u64 << VARIANTS) - 1) << (lane * VARIANTS);
            for &(key, v) in &w.free {
                if let Some(&i) = input_of.get(&key) {
                    inputs[i] = if v { inputs[i] | bit } else { inputs[i] & !bit };
                }
            }
            for &(r, v) in &w.regs {
                let e = fixed.entry(r).or_default();
                if v {
                    e.0 |= bit;
                } else {
                    e.1 |= bit;
                }
            }
        }
        let free = |r: u32| {
            let x = mix(salt ^ u64::from(r).wrapping_mul(0xC2B2_AE3D_27D4_EB4F));
            fixed.get(&r).map_or(x, |&(one, zero)| (x | one) & !zero)
        };
        // The stored values: a register tied to another follows it.
        for (word, t) in state.iter_mut().zip(&tie) {
            *word = match *t {
                Tie::Reg(cur, flip) => free(cur) ^ if flip { !0 } else { 0 },
                Tie::Const(v) => {
                    if v {
                        !0
                    } else {
                        0
                    }
                }
            };
        }
        seq.step(values, &mut state, |i, row| {
            row[0] = inputs[i];
        });
        let lanes = chunk.len() * VARIANTS;
        let mask = if lanes < 64 { (1u64 << lanes) - 1 } else { !0 };
        // Cut: the new group of a member is the pair (group, value), numbered in member order.
        let mut next: BTreeMap<(u32, u64), u32> = BTreeMap::new();
        for ((g, &i), a) in group.iter_mut().zip(&slots).zip(at) {
            let r = items[a.0];
            let v = state[i] ^ if reference[r as usize] { !0 } else { 0 };
            // The lanes of a partial batch carry no witness: they are the same for every member.
            let n = next.len() as u32;
            *g = *next.entry((*g, v & mask)).or_insert(n);
        }
    }
    group
}

/// The kernel model of the cones of the members of the subclasses that the sweep starts with:
/// made once, since the subclasses only shrink. The values hold one word a node of those cones.
struct Replay {
    scope: Scope,
    seq: Seq,
    values: Values,
    input_of: BTreeMap<u64, usize>,
}

impl Replay {
    /// # Errors
    /// `SYN1123` when the values do not fit in memory.
    fn new(m: &Model, regs: &[u32]) -> Result<Replay, Diagnostic> {
        let scope = Scope::of(m, regs);
        let seq = seq_in(m, &scope, &[], false);
        let values = Values::try_new(seq.graph(), 1).map_err(|e| {
            Diagnostic::new(
                SYN1123,
                format!("the values of the cones cannot be allocated: {e}"),
            )
        })?;
        let input_of = seq
            .inputs()
            .iter()
            .enumerate()
            .map(|(i, x)| (x.key, i))
            .collect();
        Ok(Replay {
            scope,
            seq,
            values,
            input_of,
        })
    }
}

/// What a register is tied to under the relations of a pass.
#[derive(Clone, Copy)]
enum Tie {
    /// The stored value of this register, complemented or not.
    Reg(u32, bool),
    /// A constant.
    Const(bool),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A member that a split leaves alone goes back to its proved relation in the hypothesis: a
    /// tie to the old representative that stayed would make later passes judge the readers of the
    /// member under an equality that is refuted (the passes then ask for twice the calls).
    #[test]
    fn a_member_left_alone_by_a_split_is_back_at_its_proved_relation() {
        let items: Vec<u32> = vec![0, 1, 2];
        let reference = [false; 3];
        let rel = vec![Rel::Keep; 3];
        let mut rel_h = rel.clone();
        let mut parts = Parts::new(3, vec![vec![0, 1, 2]]);
        let ctx = (&items[..], &reference[..], &rel[..]);
        let changed = assume(&mut parts, ctx, &mut rel_h);
        assert_eq!(changed, vec![1, 2]);
        assert_eq!(rel_h[2], Rel::Eq { rep: 0, inv: false });
        // Member 2 is cut from the subclass and is alone.
        parts.set(0, vec![0, 1]);
        parts.push(vec![2]);
        let changed = assume(&mut parts, ctx, &mut rel_h);
        assert_eq!(changed, vec![2]);
        assert_eq!(rel_h[2], Rel::Keep);
        assert_eq!(rel_h[1], Rel::Eq { rep: 0, inv: false });
        // A member that the budget leaves open goes back too.
        parts.remove(&[1], &mut [false; 3]);
        let changed = assume(&mut parts, ctx, &mut rel_h);
        assert_eq!(changed, vec![1]);
        assert_eq!(rel_h[1], Rel::Keep);
    }
}
