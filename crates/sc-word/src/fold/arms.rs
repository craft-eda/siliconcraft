//! Rule 6, arm specialisation under select facts, on the fold graph.
//!
//! A `onehot_mux` (or a `mux`) whose arms are cones of the same compares, each arm for one mode
//! of a small field of the select (the address match of a protection unit), holds one comparator
//! chain for each arm and mode. Where arm `i` is selected, the field has the values that its
//! condition allows, so the cone of the arm has fewer ops there. The rule clones the arm through
//! the values that depend on the field with the constructor of the graph, which folds what the
//! facts decide, and keeps the clone only when it joins a compare that the module has.
//!
//! 1. Facts. The select of a `onehot_mux` is a `concat` of one-bit conditions, the condition of
//!    data operand `i` being bit `i`. A conjunct (an operand of a one-bit `and`, flattened) of a
//!    condition that is an `eq` of a field with a constant, a `not` of one, or a one-bit extract
//!    of a field, bounds the field to a set of values. A field is a value up to its `extract` ops
//!    of at most [`FIELD_BITS`] bits, so a set is a `u64` bit mask. The `1` arm of a `mux` has the
//!    conjuncts of its select; its `0` arm has the complement when the select is one conjunct.
//! 2. Specialising. A field with one value is that constant, an `eq` of a field with a constant
//!    is a constant when the set has no value or only the value that matches, a `mux` with a
//!    decided select takes its arm, and every other op over specialised operands is built again
//!    through the constructor. A value that does not depend on the field is shared as it is.
//!    An arm that needs more than [`ARM_CLONES`] new nodes or visits more than [`ARM_VISITS`]
//!    values is left as it is, and a module takes at most [`MODULE_CLONES`] new nodes.
//! 3. Joining. The clone is kept only when a compare that it builds is a compare that the module
//!    already reads (the same operand pair, up to the canonical predicate): a clone that joins
//!    none makes the module larger (measured on `ibex.full`, 1.4 % more area, see the design
//!    page). Arithmetic ops and tagged ops are never cloned: an arm stops at them.
//!
//! Each step is exact: where the condition of the arm holds, the field is in the set and the
//! clone equals the original; where it does not hold, the select takes another arm.

use std::collections::BTreeMap;

use crate::bits::Bits;
use crate::op::{OpKind, Pred};

use super::{FoldGraph, Rule, Term};

/// The widest field that a fact bounds, in bits: a set of values is a `u64` bit mask.
pub const FIELD_BITS: u32 = 6;
/// The most new nodes of one arm.
pub const ARM_CLONES: usize = 512;
/// The most new nodes of one module.
pub const MODULE_CLONES: usize = 1 << 16;
/// The most values that one arm visits.
pub const ARM_VISITS: usize = 4096;
/// The deepest operand chain that an arm follows.
const DEPTH: u32 = 64;
/// The most conjuncts of one condition.
const CONJUNCTS: usize = 64;

/// A field: the source node, the lowest bit and the width.
type Field = (u32, u32, u32);

/// A bound that a condition puts on a field: the field and the set of its values.
type Fact = (Field, u64);

/// The set of values of a field of `w` bits, all of them.
fn full(w: u32) -> u64 {
    if w >= 6 {
        u64::MAX
    } else {
        (1u64 << (1u32 << w)) - 1
    }
}

fn mask_of(w: u32) -> u64 {
    if w >= 64 { u64::MAX } else { (1u64 << w) - 1 }
}

/// The state of one arm.
struct Arm {
    facts: Vec<Fact>,
    memo: BTreeMap<u32, u32>,
    touch: BTreeMap<u32, bool>,
    start: usize,
    visits: usize,
    over: bool,
    folds: u32,
}

/// What the constructor reports while an arm is built.
#[derive(Clone, Debug)]
pub(super) struct Join {
    /// The first node that the arm made.
    pub start: u32,
    /// Whether a compare that the arm builds is one the module already reads.
    pub joined: bool,
    /// The nodes that the module reads: a compare joins only a live node.
    pub live: Vec<bool>,
}

impl FoldGraph {
    /// The node that `n` stands for now.
    pub(super) fn fin(&self, mut n: u32) -> u32 {
        while self.rep[n as usize] != n {
            n = self.rep[n as usize];
        }
        n
    }

    fn key_of_node(&self, n: u32) -> Field {
        let mut n = self.fin(n);
        let (mut low, width) = (0, self.w(n));
        while self.vk(n) == OpKind::Extract {
            low += self.attr[n as usize][0];
            n = self.fin(self.args[n as usize][0]);
        }
        (n, low, width)
    }

    fn small_const(&self, n: u32) -> Option<u64> {
        let b = self.cb(self.fin(n))?;
        if b.width() > 64 {
            return None;
        }
        Some((0..b.width()).fold(0u64, |v, i| v | u64::from(b.bit(i)) << i))
    }

    fn fact_of_conj(&self, c: u32) -> Option<Fact> {
        let c = self.fin(c);
        match self.vk(c) {
            OpKind::Icmp if Pred::from_code(self.attr[c as usize][0]) == Some(Pred::Eq) => {
                let a = &self.args[c as usize];
                let (x, k) = match (self.small_const(a[0]), self.small_const(a[1])) {
                    (None, Some(k)) => (a[0], k),
                    (Some(k), None) => (a[1], k),
                    _ => return None,
                };
                let w = self.w(self.fin(x));
                if w > FIELD_BITS || k >= 1u64 << w {
                    return None;
                }
                Some((self.key_of_node(x), 1u64 << k))
            }
            OpKind::Not if self.w(c) == 1 => {
                let (k, s) = self.fact_of_conj(self.args[c as usize][0])?;
                Some((k, full(k.2) & !s))
            }
            OpKind::Extract if self.w(c) == 1 => Some((self.key_of_node(c), 0b10)),
            _ => None,
        }
    }

    fn conjuncts(&self, cond: u32) -> Vec<u32> {
        let mut budget = CONJUNCTS;
        let mut out = Vec::new();
        let mut stack = vec![self.fin(cond)];
        while let Some(x) = stack.pop() {
            if budget == 0 {
                return out;
            }
            budget -= 1;
            if self.vk(x) == OpKind::And && self.w(x) == 1 {
                let room = budget;
                stack.extend(
                    self.args[x as usize]
                        .iter()
                        .rev()
                        .take(room)
                        .map(|a| self.fin(*a)),
                );
            } else {
                out.push(x);
            }
        }
        out
    }

    /// The facts of the conjuncts of `cond` (of its complement when `negate`: only when it is
    /// one conjunct), a set for each field. `None` when they contradict each other.
    fn facts_of(&self, cond: u32, negate: bool) -> Option<Vec<Fact>> {
        let cs = self.conjuncts(cond);
        if negate && cs.len() != 1 {
            return Some(Vec::new());
        }
        let mut by: BTreeMap<Field, u64> = BTreeMap::new();
        for c in cs {
            let Some((k, mut s)) = self.fact_of_conj(c) else {
                continue;
            };
            if negate != (self.opts.mutation == Some(super::FoldMutation::ArmComplement)) {
                s = full(k.2) & !s;
            }
            let e = by.entry(k).or_insert(full(k.2));
            *e &= s;
            if *e == 0 {
                return None;
            }
        }
        Some(by.into_iter().collect())
    }

    /// The values of `v` where the facts hold, when `v` is a field or a part of one.
    fn vals(&self, arm: &Arm, v: u32) -> Option<(u64, u32)> {
        let (base, low, width) = self.key_of_node(v);
        if width > FIELD_BITS {
            return None;
        }
        for ((fb, fl, fw), mask) in &arm.facts {
            if base == *fb && low >= *fl && low + width <= fl + fw {
                let sh = low - fl;
                let m = mask_of(width);
                let mut out = 0u64;
                for x in 0..(1u64 << fw) {
                    if mask >> x & 1 == 1 {
                        out |= 1u64 << ((x >> sh) & m);
                    }
                }
                return Some((out, width));
            }
        }
        None
    }

    fn arith_kind(k: OpKind) -> bool {
        matches!(
            k,
            OpKind::Add
                | OpKind::Sub
                | OpKind::Mul
                | OpKind::DivU
                | OpKind::DivS
                | OpKind::ModU
                | OpKind::ModS
                | OpKind::Neg
                | OpKind::Shl
                | OpKind::ShrU
                | OpKind::ShrS
        )
    }

    fn touches(&self, arm: &mut Arm, v: u32, depth: u32) -> bool {
        let v = self.fin(v);
        if let Some(t) = arm.touch.get(&v) {
            return *t;
        }
        arm.visits += 1;
        if arm.visits > ARM_VISITS {
            arm.over = true;
            return false;
        }
        let t = if depth == 0 {
            false
        } else if self.vals(arm, v).is_some() {
            true
        } else if self.frozen[v as usize] {
            false
        } else {
            match self.kind[v as usize] {
                k if Self::arith_kind(k) => false,
                OpKind::Const => false,
                _ => self.args[v as usize]
                    .clone()
                    .into_iter()
                    .any(|a| self.touches(arm, a, depth - 1)),
            }
        };
        arm.touch.insert(v, t);
        t
    }

    fn const_node(&mut self, w: u32, val: u64) -> u32 {
        let b = Bits::from_u64(w, val).unwrap_or_else(|_| Bits::zero(w));
        self.konst(b)
    }

    fn spec(&mut self, arm: &mut Arm, v: u32) -> u32 {
        let v = self.fin(v);
        if let Some(r) = arm.memo.get(&v) {
            return *r;
        }
        let out = self.spec_inner(arm, v);
        arm.memo.insert(v, out);
        out
    }

    fn spec_inner(&mut self, arm: &mut Arm, v: u32) -> u32 {
        let w = self.w(v);
        if let Some((set, vw)) = self.vals(arm, v) {
            if set.is_power_of_two() && vw == w {
                arm.folds += 1;
                return self.const_node(w, u64::from(set.trailing_zeros()));
            }
            return v;
        }
        if !self.touches(arm, v, DEPTH) {
            return v;
        }
        if self.kind.len() - arm.start > ARM_CLONES {
            arm.over = true;
            return v;
        }
        let kind = self.kind[v as usize];
        let args: Vec<u32> = self.args[v as usize].iter().map(|a| self.fin(*a)).collect();
        if kind == OpKind::Icmp && Pred::from_code(self.attr[v as usize][0]) == Some(Pred::Eq) {
            for (x, c) in [(args[0], args[1]), (args[1], args[0])] {
                if let (Some((set, vw)), Some(k)) = (self.vals(arm, x), self.small_const(c))
                    && vw == self.w(x)
                {
                    let hit = k < (1u64 << vw) && set >> k & 1 == 1;
                    let verdict = if hit {
                        set.is_power_of_two().then_some(true)
                    } else {
                        Some(false)
                    };
                    if let Some(eq) = verdict {
                        arm.folds += 1;
                        return self.const_node(1, u64::from(eq));
                    }
                }
            }
        }
        if kind == OpKind::Mux {
            let s = self.spec(arm, args[0]);
            if let Some(c) = self.small_const(s) {
                arm.folds += 1;
                return self.spec(arm, if c == 1 { args[1] } else { args[2] });
            }
        }
        let new_args: Vec<u32> = args.iter().map(|a| self.spec(arm, *a)).collect();
        if new_args == args {
            return v;
        }
        let (attr, width) = (self.attr[v as usize], self.width[v as usize]);
        self.mk(Term::new(kind, attr, width, new_args), None)
    }

    /// Specialises the arms of every select. Run after [`FoldGraph::run`].
    pub(super) fn specialise_arms(&mut self) {
        let order = self.order.clone();
        let mut live = self.live_nodes();
        let mut made = 0usize;
        for s in order {
            let s = self.fin(s);
            if self.frozen[s as usize]
                || !matches!(self.kind[s as usize], OpKind::OnehotMux | OpKind::Mux)
            {
                continue;
            }
            let args: Vec<u32> = self.args[s as usize].iter().map(|a| self.fin(*a)).collect();
            let arms = self.arm_facts(s, &args);
            let mut targs = args.clone();
            let mut changed = false;
            for (idx, facts) in arms {
                if facts.is_empty() || made > MODULE_CLONES {
                    continue;
                }
                let start = self.kind.len();
                let mut arm = Arm {
                    facts,
                    memo: BTreeMap::new(),
                    touch: BTreeMap::new(),
                    start,
                    visits: 0,
                    over: false,
                    folds: 0,
                };
                live.resize(start, false);
                self.join = Some(Join {
                    start: u32::try_from(start).unwrap_or(u32::MAX),
                    joined: false,
                    live: std::mem::take(&mut live),
                });
                let old = args[idx];
                let new = self.spec(&mut arm, old);
                let join = self.join.take();
                let joined = join.as_ref().is_some_and(|j| j.joined);
                live = join.map(|j| j.live).unwrap_or_default();
                made += self.kind.len() - start;
                live.resize(self.kind.len(), false);
                if arm.over {
                    self.stats.arm_over_budget += 1;
                }
                if arm.over || new == old || !joined {
                    continue;
                }
                for l in &mut live[start..] {
                    *l = true;
                }
                self.stats.fired[Rule::ArmSpecialise as usize] += 1;
                targs[idx] = new;
                changed = true;
            }
            if changed {
                let (attr, width) = (self.attr[s as usize], self.width[s as usize]);
                let n = self.mk(Term::new(self.kind[s as usize], attr, width, targs), None);
                live.resize(self.kind.len(), false);
                self.rep[s as usize] = n;
            }
        }
    }

    /// The arms of a select and the facts that each one is seen under: `(operand index, facts)`.
    fn arm_facts(&self, s: u32, args: &[u32]) -> Vec<(usize, Vec<Fact>)> {
        let mut out = Vec::new();
        match self.kind[s as usize] {
            OpKind::OnehotMux => {
                let sel = self.fin(args[0]);
                if self.vk(sel) != OpKind::Concat {
                    return out;
                }
                let n = u32::try_from(args.len())
                    .unwrap_or(u32::MAX)
                    .saturating_sub(1);
                let mut off = 0u32;
                for part in self.args[sel as usize].iter().rev() {
                    let part = self.fin(*part);
                    let w = self.w(part);
                    if w == 1
                        && off < n
                        && let Some(f) = self.facts_of(part, false)
                    {
                        out.push((off as usize + 1, f));
                    }
                    off += w;
                }
            }
            OpKind::Mux => {
                if let Some(f) = self.facts_of(args[0], false) {
                    out.push((1, f));
                }
                if let Some(f) = self.facts_of(args[0], true) {
                    out.push((2, f));
                }
            }
            _ => {}
        }
        out
    }
}
