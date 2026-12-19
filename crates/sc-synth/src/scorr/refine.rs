//! The refinement of the classes of the register correspondence by counterexample, as van Eijk
//! and the `scorr` of ABC do it \[@vaneijk00, section IV; @mishchenko08, Fig. 3.2\].
//!
//! A class is registers that the simulation did not tell apart; the registers that never left
//! their reference value are a class too, asserted constant, and what the induction refutes of
//! it is no constant (the drop is exact), so it is refined as a class of equal registers. The
//! induction assumes that all of them are equal and drops the members whose next state differs;
//! a dropped member is not alone, since the model that refutes `r == c0` is the same for every
//! member that does not fire the enable of `c0`.
//!
//! The induction (`induct::fixed_point`) hands the counterexamples it finds to a `Splitter`
//! (no solver call of its own), a wave of tasks at a time (`Refiner::observe`). A
//! counterexample is a state that satisfies the hypothesis of its round, so a pair of registers
//! whose next states it tells apart is no pair of the greatest fixed point, whatever the classes
//! were. The splitter replays the counterexamples of a wave on the kernel (`sc-sim`, one step of
//! a model that holds the cones of the members of the classes that have a refuted member,
//! 16 counterexamples of `VARIANTS` lanes a batch, the leaves that a counterexample does not fix
//! at fixed random words that differ from lane to lane, the registers that the hypothesis ties
//! following their representative) and cuts those classes by the next-state value of every
//! member: one counterexample splits every one of them that it tells apart. A class without a
//! refuted member is not replayed. At the end of the round `Refiner::cut` gives the relations of
//! the new groups, which are the hypothesis of the next round, so a member that reads a register
//! of another class is judged under the hypothesis of the whole partition and the result does
//! not depend on the seed of the simulation that made the classes.
//!
//! A relation that the groups give to a register that had none in this fixed point, or a refuted
//! member that no counterexample tells from its class, is an internal error (`SYN1125`,
//! `SYN1124`): the first would leave the dependency lists of the induction incomplete, the second
//! means the replay missed a counterexample.
//!
//! Search first (AGENTS.md): `clock_gating/share.rs` refines classes by SAT too, but over the
//! Bit IR cones of enable literals, with its own signatures and a sink-driven sweep; its frame
//! is not the register frame of `SatCkt`, and the sweep of `sc_logic` (fraig) works on a
//! combinational graph with no registers to assume. The replay is `sc_sim::Seq::step` on the
//! model that `sim.rs` already builds.
//!
//! Parallel: the replay is a call of the kernel (parallel by level); the serial parts are the
//! cut of the groups after a batch and the tie table of a wave, each one pass over the members of
//! the classes with a refuted member and the registers of their model, so a round costs in
//! proportion to its refutations. Memory: the cones of those members as a kernel model and its
//! values (one word a node of those cones), one group number and one flag a member, and the
//! counterexamples of one wave (`induct::WAVE_TASKS` tasks of at most `TASK_OBLIGATIONS`
//! counterexamples, each cut to the leaves of the cones that it tells apart), freed after the
//! wave; the wave does not depend on the thread count, so the result does not either.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_logic::window::Marks;
use sc_sim::{Seq, Values, mix};

use super::induct::{Refiner, Rel, Witness, roots_of};
use super::model::{Kind, Model};
use super::sim::{CUT_KEY, Scope, seq_in};
use crate::codes::{SYN1123, SYN1124, SYN1125};

/// A class of the outer loop: registers in ascending order. A constant class is asserted equal to
/// their reference values; any other class is asserted equal to its first member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Block {
    /// The register indexes.
    pub items: Vec<u32>,
    /// Whether the class is a constant class.
    pub konst: bool,
}

/// The times the base may refute the relations of a member before it is in no class (our own
/// value: the second chance is the class of the members that failed together).
const MAX_STRIKES: u8 = 2;

/// The witnesses that one batch of the replay holds.
const WITNESSES_PER_BATCH: usize = 16;

/// The lanes that one witness gets in the replay: the leaves it fixes are the same in each, the
/// others differ from lane to lane. Our own value.
const VARIANTS: usize = 4;

/// The faults of the splitter, for the tests of the checks that catch them.
#[derive(Copy, Clone, Debug, Default)]
pub(super) struct Faults {
    /// The replay fixes no leaf, so no counterexample tells a member from its class.
    pub blind: bool,
    /// A refuted constant is in no class.
    pub drop_consts: bool,
    /// The representative of a group is its second member.
    pub second_is_first: bool,
}

/// The classes of the registers of a module, cut by the counterexamples of the induction.
///
/// A class is a group of members, and the relations that a group assumes follow from it alone:
/// the members that are still constant candidates are each constant; the others are equal to the
/// first of them. The hypothesis of every round is the partition that the counterexamples so far
/// leave, never less: a counterexample is a state that satisfies the hypothesis of its round,
/// which holds all the equalities of the greatest fixed point, so what it separates is separate
/// in it.
pub(super) struct Splitter<'a> {
    m: &'a Model,
    /// The registers of the classes, ascending.
    items: Vec<u32>,
    /// The group of each member (by position in `items`): the members of one group have the same
    /// key and the same next-state value in every lane of every counterexample replayed so far.
    group: Vec<u32>,
    /// The members of each group, ascending by position.
    by_group: BTreeMap<u32, Vec<usize>>,
    /// The next group number that no group has.
    fresh: u32,
    /// Whether the member is still a constant candidate (its class was a constant class and no
    /// counterexample or base refuted the constant).
    konst: Vec<bool>,
    /// Whether the member is out of every class: the budget left it open, or the base refuted
    /// its relations twice.
    excluded: Vec<bool>,
    /// How many times the base refuted a relation of the member.
    strikes: Vec<u8>,
    /// The reference value of each register.
    reference: Vec<bool>,
    /// The members of the groups that this round replayed (whole groups, ascending).
    touched: BTreeSet<usize>,
    faults: Faults,
    /// The registers whose relation may change (the fault that proves one class at a time).
    allowed: Option<Vec<bool>>,
}

impl<'a> Splitter<'a> {
    /// The splitter of `blocks`, each cut by the `keys` of its members (members with another key
    /// are not equal at the reference point of the base, so they start in other groups).
    pub(super) fn new(
        m: &'a Model,
        blocks: &[(Block, Vec<Option<u64>>)],
        reference: &[bool],
        faults: Faults,
    ) -> Splitter<'a> {
        let mut at: Vec<(u32, u32, bool)> = Vec::new();
        let mut ids: BTreeMap<(usize, Option<u64>), u32> = BTreeMap::new();
        for (b, (blk, keys)) in blocks.iter().enumerate() {
            for (&r, &k) in blk.items.iter().zip(keys) {
                let n = ids.len() as u32;
                let g = *ids.entry((b, k)).or_insert(n);
                at.push((r, g, blk.konst));
            }
        }
        at.sort_unstable();
        let group: Vec<u32> = at.iter().map(|a| a.1).collect();
        let mut by_group: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for (x, &g) in group.iter().enumerate() {
            by_group.entry(g).or_default().push(x);
        }
        Splitter {
            m,
            fresh: u32::try_from(ids.len()).unwrap_or(u32::MAX),
            konst: at.iter().map(|a| a.2).collect(),
            excluded: vec![false; at.len()],
            strikes: vec![0; at.len()],
            reference: reference.to_vec(),
            items: at.iter().map(|a| a.0).collect(),
            group,
            by_group,
            touched: BTreeSet::new(),
            faults,
            allowed: None,
        }
    }

    /// Restricts the changes of relations to the registers marked in `allowed`.
    pub(super) fn allow_only(&mut self, allowed: Option<Vec<bool>>) {
        self.allowed = allowed;
    }

    /// The members of each group, by group, as register indexes (the classes of the fault that
    /// proves one class at a time).
    pub(super) fn classes(&self) -> Vec<Vec<u32>> {
        self.by_group
            .values()
            .map(|xs| {
                xs.iter()
                    .filter(|&&x| !self.excluded[x])
                    .map(|&x| self.items[x])
                    .collect::<Vec<u32>>()
            })
            .filter(|c| !c.is_empty())
            .collect()
    }

    fn pos(&self, r: u32) -> Option<usize> {
        self.items.binary_search(&r).ok()
    }

    /// The relation that each member of one group has: a constant candidate is its reference
    /// value, the others are equal to the first of them that is no constant candidate (the
    /// second of them under the fault `second_is_first`). A member in no class has none.
    fn relations_of(&self, members: &[usize], second: bool, mut put: impl FnMut(u32, Rel)) {
        let active: Vec<u32> = members
            .iter()
            .filter(|&&x| !self.excluded[x] && !self.konst[x])
            .map(|&x| self.items[x])
            .collect();
        let rep = if second && active.len() >= 2 {
            Some(active[1])
        } else {
            active.first().copied()
        };
        for &x in members {
            let r = self.items[x];
            if self.excluded[x] {
                put(r, Rel::Keep);
            } else if self.konst[x] {
                put(r, Rel::Const(self.reference[r as usize]));
            } else if Some(r) == rep {
                put(r, Rel::Keep);
            } else if let Some(f) = rep {
                put(
                    r,
                    Rel::Eq {
                        rep: f,
                        inv: self.reference[r as usize] ^ self.reference[f as usize],
                    },
                );
            }
        }
    }

    /// The relation that every register has under the groups. A register in no class has none.
    pub(super) fn hypothesis(&self, registers: usize) -> Vec<Rel> {
        let mut rel = vec![Rel::Keep; registers];
        for xs in self.by_group.values() {
            self.relations_of(xs, false, |r, x| rel[r as usize] = x);
        }
        rel
    }

    /// The members whose base failed leave their classes: with the others that failed (and have
    /// the same group and key) they are a class of their own, none of them a constant, and the
    /// base asks their relations once more. A member whose base fails a second time is in no
    /// class (`MAX_STRIKES`): the groups of equal key that the base refutes all the way down
    /// would otherwise take a base round for each member of them, and a round costs the module.
    /// The members that the budget left open are in no class.
    pub(super) fn leave(&mut self, failed: &[(u32, Option<u64>)], open: &[u32]) {
        let mut by_key: BTreeMap<(u32, Option<u64>), u32> = BTreeMap::new();
        for &(r, k) in failed {
            if let Some(x) = self.pos(r) {
                self.konst[x] = false;
                self.strikes[x] = self.strikes[x].saturating_add(1);
                if self.strikes[x] >= MAX_STRIKES {
                    self.excluded[x] = true;
                } else {
                    let old = self.group[x];
                    let fresh = &mut self.fresh;
                    self.group[x] = *by_key.entry((old, k)).or_insert_with(|| {
                        *fresh += 1;
                        *fresh - 1
                    });
                }
            }
        }
        for &r in open {
            if let Some(x) = self.pos(r) {
                self.excluded[x] = true;
            }
        }
        self.reindex();
    }

    /// The index of the groups again, from the group of every member.
    fn reindex(&mut self) {
        self.by_group.clear();
        for (x, &g) in self.group.iter().enumerate() {
            self.by_group.entry(g).or_default().push(x);
        }
    }

    /// Replays the counterexamples `witnesses` of a wave, which refuted the registers `failed`,
    /// and cuts the groups that hold them: one step of the kernel on a model of the cones of
    /// the members of those groups, 16 counterexamples of `VARIANTS` lanes a batch, the leaves
    /// that a counterexample does not fix at random words, the registers that the relations
    /// `rel_h` of the round tie following their representative.
    fn replay(
        &mut self,
        rel_h: &[Rel],
        failed: &[u32],
        witnesses: &[Witness],
    ) -> Result<(), Diagnostic> {
        if self.faults.blind || witnesses.is_empty() {
            return Ok(());
        }
        let groups: BTreeSet<u32> = failed
            .iter()
            .filter_map(|&r| self.pos(r))
            .map(|x| self.group[x])
            .collect();
        let mut at: Vec<usize> = groups
            .iter()
            .flat_map(|g| self.by_group.get(g).into_iter().flatten().copied())
            .filter(|&x| !self.excluded[x])
            .collect();
        at.sort_unstable();
        if at.is_empty() {
            return Ok(());
        }
        self.touched.extend(at.iter().copied());
        let regs: Vec<u32> = at.iter().map(|&x| self.items[x]).collect();
        let mut model = Replay::new(self.m, &regs)?;
        let slots: Vec<usize> = regs.iter().map(|&r| model.scope.slot(r)).collect();
        let Replay {
            scope,
            seq,
            values,
            input_of,
        } = &mut model;
        let local = scope.regs();
        let tie = ties(local, rel_h);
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
            // Cut: the new group of a member is the pair (group, value), numbered in member
            // order from the next number that no group has. The lanes of a partial batch carry
            // no witness: the same for every member.
            let mut next: BTreeMap<(u32, u64), u32> = BTreeMap::new();
            for (&x, &i) in at.iter().zip(&slots) {
                let r = self.items[x];
                let v = (state[i] ^ if self.reference[r as usize] { !0 } else { 0 }) & mask;
                let fresh = &mut self.fresh;
                self.group[x] = *next.entry((self.group[x], v)).or_insert_with(|| {
                    *fresh += 1;
                    *fresh - 1
                });
            }
        }
        for g in groups {
            self.by_group.remove(&g);
        }
        // The new groups of the members: the old groups were made of them only.
        for &x in &at {
            self.by_group.entry(self.group[x]).or_default().push(x);
        }
        Ok(())
    }
}

impl Refiner for Splitter<'_> {
    fn observe(
        &mut self,
        rel: &[Rel],
        failed: &[u32],
        witnesses: &[Witness],
    ) -> Result<(), Diagnostic> {
        self.replay(rel, failed, witnesses)
    }

    fn cut(
        &mut self,
        rel: &[Rel],
        failed: &[u32],
        undecided: &[u32],
    ) -> Result<Vec<(u32, Rel)>, Diagnostic> {
        for &r in failed {
            if let Some(x) = self.pos(r) {
                if self.konst[x] && self.faults.drop_consts {
                    self.excluded[x] = true;
                }
                self.konst[x] = false;
                self.touched.insert(x);
                if let Some(xs) = self.by_group.get(&self.group[x]) {
                    self.touched.extend(xs.iter().copied());
                }
            }
        }
        for &r in undecided {
            if let Some(x) = self.pos(r) {
                self.excluded[x] = true;
                self.touched.insert(x);
                if let Some(xs) = self.by_group.get(&self.group[x]) {
                    self.touched.extend(xs.iter().copied());
                }
            }
        }
        // The groups that this round touched, whole.
        let mut groups: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for &x in &self.touched {
            groups.entry(self.group[x]).or_default().push(x);
        }
        self.touched.clear();
        let second = self.faults.second_is_first;
        let mut want: Vec<(u32, Rel)> = Vec::new();
        for xs in groups.values() {
            self.relations_of(xs, second, |r, x| want.push((r, x)));
        }
        let mut changes = Vec::new();
        for (r, new) in want {
            let old = rel[r as usize];
            if new == old {
                if failed.binary_search(&r).is_ok() {
                    // The class the member was refuted in still holds it, and no counterexample
                    // tells it from the others.
                    return Err(Diagnostic::new(
                        SYN1124,
                        format!(
                            "register {r} was refuted in its class and no counterexample tells it from the others"
                        ),
                    ));
                }
                continue;
            }
            if !self.allowed.as_ref().is_none_or(|a| a[r as usize]) {
                continue;
            }
            if old == Rel::Keep && new != Rel::Keep {
                return Err(Diagnostic::new(
                    SYN1125,
                    format!("the groups give register {r}, which had no relation, a relation"),
                ));
            }
            changes.push((r, new));
        }
        Ok(changes)
    }
}

/// The register that each register of `local` follows through the relations `rel_h`, and whether
/// it is complemented; a constant follows no register.
fn ties(local: &[u32], rel_h: &[Rel]) -> Vec<Tie> {
    local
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
        .collect()
}

/// A leaf of a cone: a free source (by its key in the kernel model) or a register.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Leaf {
    Free(u64),
    Reg(u32),
}

/// The leaves that the next-state function of `r` reads, sorted.
pub(super) fn cone_leaves(m: &Model, r: usize, rel_h: &[Rel], seen: &mut Marks) -> BTreeSet<Leaf> {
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

/// The kernel model of the cones of the members of the classes: made once, since the classes only
/// shrink. The values hold one word a node of those cones.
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
