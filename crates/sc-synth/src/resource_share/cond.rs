//! The activation condition of an op: when its value can matter to what a module shows.
//!
//! A condition is a formula over atoms. An atom is a one-bit value or one bit of a select
//! vector. The activation of the result of an op is the disjunction, over its readers, of the
//! conditions under which the reader passes it on, each and-ed with the activation of the
//! reader's own result. The walk is conservative, so the condition holds for the lowered form
//! too (a larger condition only costs a share, never makes a wrong one):
//!
//! - a `mux` passes an arm under its select (or its complement). An arm beside an `undef`
//!   arm passes always, because the refinement may pick the other arm for the free value;
//! - arm `i` of a `onehot_mux` passes under bit `i` of the select, not under "exactly bit i";
//! - a path that enters a `mux` or `onehot_mux` by the select adds no condition;
//! - `output`, `reg`, `latch`, `clock_gate`, `inst` and `tristate` read their operands always
//!   (the walk never passes a state op, so no condition of a later cycle is used);
//! - an op whose fanout reaches a cycle of words is always active;
//! - every other op passes an operand under the activation of its result.
//!
//! Formulas are hash-consed in an [`Arena`]. Past the cap of the arena a node is `True`, which
//! is a larger condition, so the answer stays sound.

use std::collections::BTreeMap;

use craft_word::{OpKind, ValueId};

use super::ShareFault;
use super::graph::ModGraph;

/// The id of a node of an [`Arena`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct CondId(pub(super) u32);

/// One node of a formula.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Cond {
    True,
    False,
    /// Bit `bit` of the value.
    Atom(ValueId, u32),
    /// The complement of an atom.
    Not(CondId),
    And(CondId, CondId),
    Or(CondId, CondId),
}

/// The formulas of one module.
pub(super) struct Arena {
    nodes: Vec<Cond>,
    intern: BTreeMap<Cond, CondId>,
    cap: usize,
    /// Set when a node was made `True` because the cap was reached.
    pub(super) overflow: bool,
}

pub(super) const TRUE: CondId = CondId(0);
pub(super) const FALSE: CondId = CondId(1);

impl Arena {
    pub(super) fn new(cap: usize) -> Arena {
        let mut a = Arena {
            nodes: Vec::new(),
            intern: BTreeMap::new(),
            cap,
            overflow: false,
        };
        a.push(Cond::True);
        a.push(Cond::False);
        a
    }

    fn push(&mut self, c: Cond) -> CondId {
        let id = CondId(u32::try_from(self.nodes.len()).unwrap_or(u32::MAX));
        self.nodes.push(c);
        self.intern.insert(c, id);
        id
    }

    fn make(&mut self, c: Cond) -> CondId {
        if let Some(id) = self.intern.get(&c) {
            return *id;
        }
        if self.nodes.len() >= self.cap {
            self.overflow = true;
            return TRUE;
        }
        self.push(c)
    }

    pub(super) fn get(&self, c: CondId) -> Cond {
        self.nodes[c.0 as usize]
    }

    pub(super) fn snapshot(&self) -> Vec<Cond> {
        self.nodes.clone()
    }

    pub(super) fn atom(&mut self, v: ValueId, bit: u32) -> CondId {
        self.make(Cond::Atom(v, bit))
    }

    /// The complement of an atom (or of `True` and `False`).
    pub(super) fn not(&mut self, a: CondId) -> CondId {
        match self.get(a) {
            Cond::True => FALSE,
            Cond::False => TRUE,
            Cond::Not(x) => x,
            _ => self.make(Cond::Not(a)),
        }
    }

    fn contains(&self, parent: CondId, child: CondId) -> bool {
        match self.get(parent) {
            Cond::And(x, y) | Cond::Or(x, y) => x == child || y == child,
            _ => false,
        }
    }

    pub(super) fn and(&mut self, a: CondId, b: CondId) -> CondId {
        if a == FALSE || b == FALSE {
            return FALSE;
        }
        if a == TRUE || a == b {
            return b;
        }
        if b == TRUE {
            return a;
        }
        if self.get(a) == Cond::Not(b) || self.get(b) == Cond::Not(a) {
            return FALSE;
        }
        // a & (a | x) = a
        if matches!(self.get(b), Cond::Or(..)) && self.contains(b, a) {
            return a;
        }
        if matches!(self.get(a), Cond::Or(..)) && self.contains(a, b) {
            return b;
        }
        let (x, y) = if a < b { (a, b) } else { (b, a) };
        self.make(Cond::And(x, y))
    }

    pub(super) fn or(&mut self, a: CondId, b: CondId) -> CondId {
        if a == TRUE || b == TRUE {
            return TRUE;
        }
        if a == FALSE || a == b {
            return b;
        }
        if b == FALSE {
            return a;
        }
        if self.get(a) == Cond::Not(b) || self.get(b) == Cond::Not(a) {
            return TRUE;
        }
        // a | (a & x) = a
        if matches!(self.get(b), Cond::And(..)) && self.contains(b, a) {
            return a;
        }
        if matches!(self.get(a), Cond::And(..)) && self.contains(a, b) {
            return b;
        }
        let (x, y) = if a < b { (a, b) } else { (b, a) };
        self.make(Cond::Or(x, y))
    }

    /// The atoms under `c`, as (value, bit), ascending, no repeats.
    pub(super) fn atoms(&self, c: CondId, out: &mut Vec<(ValueId, u32)>) {
        let mut seen = vec![false; self.nodes.len()];
        let mut stack = vec![c];
        while let Some(x) = stack.pop() {
            if std::mem::replace(&mut seen[x.0 as usize], true) {
                continue;
            }
            match self.get(x) {
                Cond::Atom(v, b) => out.push((v, b)),
                Cond::Not(y) => stack.push(y),
                Cond::And(y, z) | Cond::Or(y, z) => {
                    stack.push(y);
                    stack.push(z);
                }
                Cond::True | Cond::False => {}
            }
        }
        out.sort_unstable();
        out.dedup();
    }

    /// The number of and/or nodes under `c`: what building the formula costs in gates.
    pub(super) fn gates(&self, c: CondId) -> u32 {
        let mut seen = vec![false; self.nodes.len()];
        let mut stack = vec![c];
        let mut n = 0;
        while let Some(x) = stack.pop() {
            if std::mem::replace(&mut seen[x.0 as usize], true) {
                continue;
            }
            match self.get(x) {
                Cond::Not(y) => stack.push(y),
                Cond::And(y, z) | Cond::Or(y, z) => {
                    n += 1;
                    stack.push(y);
                    stack.push(z);
                }
                _ => {}
            }
        }
        n
    }
}

/// The activation of every node. A node on a cycle of words, or that reads one, is not in
/// the order and keeps `True`; so does every node upstream of one, because one of its readers
/// is such a node.
pub(super) fn activations(
    g: &ModGraph,
    arena: &mut Arena,
    fault: Option<ShareFault>,
) -> Vec<CondId> {
    let n = g.len();
    let mut act = vec![TRUE; n];
    let blind = fault.and_then(ShareFault::blind_kind);
    // Sinks first: the readers of a node come before it.
    let mut by_order: Vec<u32> = g.order.clone();
    by_order.reverse();
    for p in by_order {
        let pi = p as usize;
        let mut acc = FALSE;
        // The fault of a blind observation point matters only where something else reads the
        // node too, so it is looked up for that fault only.
        let others =
            blind.is_some_and(|k| g.users[pi].iter().any(|(u, _)| g.kinds[*u as usize] != k));
        for (u, pos) in &g.users[pi] {
            let ui = *u as usize;
            let contrib = match g.kinds[ui] {
                // A write port is read at every edge, as a register is: its memory is state.
                k if others && Some(k) == blind => FALSE,
                OpKind::Output
                | OpKind::WritePort
                | OpKind::Reg
                | OpKind::Latch
                | OpKind::ClockGate
                | OpKind::Inst
                | OpKind::Tristate => TRUE,
                OpKind::Mux => mux_arm(g, arena, act[ui], *u, *pos, fault),
                OpKind::OnehotMux => {
                    if *pos == 0 {
                        if fault == Some(ShareFault::SelectNotObserved) {
                            FALSE
                        } else {
                            act[ui]
                        }
                    } else if fault == Some(ShareFault::OnehotArmBitZero) {
                        let sel = g.args[ui][0];
                        let atom = arena.atom(sel, 0);
                        arena.and(atom, act[ui])
                    } else {
                        let sel = g.args[ui][0];
                        let atom = arena.atom(sel, pos - 1);
                        arena.and(atom, act[ui])
                    }
                }
                _ => act[ui],
            };
            acc = arena.or(acc, contrib);
            if acc == TRUE {
                break;
            }
        }
        act[pi] = acc;
    }
    act
}

fn mux_arm(
    g: &ModGraph,
    arena: &mut Arena,
    own: CondId,
    u: u32,
    pos: u32,
    fault: Option<ShareFault>,
) -> CondId {
    let args = &g.args[u as usize];
    if pos == 0 {
        return if fault == Some(ShareFault::SelectNotObserved) {
            FALSE
        } else {
            own
        };
    }
    let other = if pos == 1 { args[2] } else { args[1] };
    let other_free = fault != Some(ShareFault::UndefArmConditional)
        && g.node_of(other)
            .is_some_and(|o| g.kinds[o as usize] == OpKind::Undef);
    if other_free {
        return own;
    }
    let s = arena.atom(args[0], 0);
    let first = (pos == 1) != (fault == Some(ShareFault::SwappedArm));
    let lit = if first { s } else { arena.not(s) };
    arena.and(lit, own)
}
