//! The metavalues of a value that the hardware chooses among static ones.
//!
//! An element of a constant table at a moving index, a moving slice of one and the result of a
//! choice can be a metavalue for some inputs. Its bits are undefined, so an operation that looks
//! at the values of the type cannot read it from them. [`Ops::kinds`] says which metavalues each
//! bit can have, and [`Ops::marks`] makes the logic that says where there is one now. It follows
//! the ops that made the value, and ends at the placeholder of a signal: a metavalue that is
//! assigned is free (IEEE 1076-2008 16.8.2.4.9).

use sc_word::{OpKind, OpSpec, Pred, ValueId};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::R;
use super::emit::{DRIVEN, Ops, Place, is_meta};
use super::expr::{Node, Val};
use super::unit::Body;
use crate::vhdl::{LOGIC_ANY, LOGIC_UNKNOWN, LOGIC_UNSET};

/// Any metavalue, by an operation that [`Ops::marks`] has no logic for.
const OPEN: u16 = u16::MAX;

/// The set of the one metavalue `cell`.
pub(super) const fn kind(cell: u8) -> u16 {
    1 << cell
}

/// The result of an operation on elements that can have the metavalues `of`: `'U'` may stay, and
/// any other one gives `'X'`.
fn worked(of: u16) -> u16 {
    match of {
        0 | OPEN => of,
        _ => kind(LOGIC_UNKNOWN) | (of & kind(LOGIC_UNSET)),
    }
}

/// Where a value has a metavalue now, one bit for each of its bits.
#[derive(Clone, Copy, Debug)]
pub(super) struct Marks {
    /// Any metavalue.
    pub(super) meta: ValueId,
    /// `'-'`.
    pub(super) any: ValueId,
}

/// What is known of the values that were looked at.
#[derive(Default)]
pub(super) struct Metas {
    /// The metavalues that each bit can have, the lowest first, if one can have any.
    kinds: BTreeMap<ValueId, Option<Rc<[u16]>>>,
    marks: BTreeMap<ValueId, Marks>,
    /// Results that are no metavalue though an operand can be one.
    clean: BTreeSet<ValueId>,
    /// The results of the arithmetic operations, each with its operands. All of one is `'X'` for a
    /// metavalue in an operand.
    sums: BTreeMap<ValueId, Rc<[ValueId]>>,
}

impl Metas {
    /// Whether `v` has metavalues that its parts do not say, so that a part of it is taken of it
    /// alone.
    pub(super) fn is_sum(&self, v: ValueId) -> bool {
        self.sums.contains_key(&v)
    }
}

impl Ops<'_> {
    /// The operands that can bring a metavalue to `v`.
    fn sources(&self, v: ValueId) -> Vec<ValueId> {
        if self.fixed(v).is_some() || self.metas.clean.contains(&v) {
            return Vec::new();
        }
        if let Some(args) = self.metas.sums.get(&v) {
            return args.to_vec();
        }
        let op = self.ir.value_op(v);
        match self.ir.op_kind(op) {
            OpKind::Extract
            | OpKind::Concat
            | OpKind::Replicate
            | OpKind::Zext
            | OpKind::Sext
            | OpKind::Bitcast
            | OpKind::Mux
            | OpKind::OnehotMux
            | OpKind::ArrayGet
            | OpKind::ArrayInject
            | OpKind::Shiftx
            | OpKind::Shl
            | OpKind::ShrU
            | OpKind::ShrS
            | OpKind::Not
            | OpKind::And
            | OpKind::Or
            | OpKind::Xor
            | OpKind::AndR
            | OpKind::OrR
            | OpKind::XorR
            | OpKind::Add
            | OpKind::Sub
            | OpKind::Mul
            | OpKind::Neg
            | OpKind::DivU
            | OpKind::DivS
            | OpKind::ModU
            | OpKind::ModS => self.ir.op_args(op),
            // A comparison has the logic for them in it, and a store or a port has no static value.
            _ => Vec::new(),
        }
    }

    /// Calls `make` for `v` and each value below it that `is_done` does not know, operands first.
    fn below(
        &mut self,
        v: ValueId,
        is_done: impl Fn(&Self, ValueId) -> bool,
        mut make: impl FnMut(&mut Self, ValueId, &[ValueId]) -> R<()>,
    ) -> R<()> {
        let mut todo = vec![v];
        while let Some(&v) = todo.last() {
            if is_done(self, v) {
                todo.pop();
                continue;
            }
            let args = self.sources(v);
            let count = todo.len();
            todo.extend(args.iter().filter(|a| !is_done(self, **a)));
            if todo.len() == count {
                make(self, v, &args)?;
                todo.pop();
            }
        }
        Ok(())
    }

    /// The metavalues that each bit of `v` can have, the lowest first, if one can have any.
    pub(super) fn kinds(&mut self, v: ValueId) -> Option<Rc<[u16]>> {
        if !self.has_odd() {
            return None;
        }
        let is_done = |ops: &Self, v: ValueId| ops.metas.kinds.contains_key(&v);
        let done = self.below(v, is_done, |ops, v, args| {
            let kinds = ops.kinds_of(v, args);
            ops.metas.kinds.insert(v, kinds);
            Ok(())
        });
        done.ok()?;
        self.metas.kinds.get(&v)?.clone()
    }

    /// See [`Ops::kinds`]; those of the operands `args` are known.
    fn kinds_of(&self, v: ValueId, args: &[ValueId]) -> Option<Rc<[u16]>> {
        let width = self.width(v) as usize;
        if let Some(cells) = self.fixed(v) {
            let kinds = cells.iter().map(|c| if is_meta(*c) { kind(*c) } else { 0 });
            return cells.iter().any(|c| is_meta(*c)).then(|| kinds.collect());
        }
        let of = |a: ValueId| self.metas.kinds.get(&a).and_then(Option::as_deref);
        if args.iter().all(|a| of(*a).is_none()) {
            return None;
        }
        if self.metas.is_sum(v) {
            let is_open = args
                .iter()
                .any(|a| of(*a).is_some_and(|k| k.contains(&OPEN)));
            let all = if is_open { OPEN } else { kind(LOGIC_UNKNOWN) };
            return Some(vec![all; width].into());
        }
        let op = self.ir.value_op(v);
        // The bit `i` of operand `a`.
        let bit = |a: ValueId, i: usize| of(a).map_or(0, |k| k[i]);
        let all = |a: ValueId| of(a).map_or(0, |k| k.iter().fold(0, |all, k| all | k));
        // What the bits from `i` up, or those up to `i`, can bring to bit `i`.
        let from = |a: ValueId, up: bool| -> Vec<u16> {
            let count = self.width(a) as usize;
            let mut out = vec![0; count];
            let mut sum = 0;
            for i in 0..count {
                let i = if up { i } else { count - 1 - i };
                sum |= bit(a, i);
                out[i] = sum;
            }
            out
        };
        let own = self.width(args[0]) as usize;
        let out: Vec<u16> = match (self.ir.op_kind(op), args) {
            (OpKind::Extract, [a]) => {
                let low = self.ir.op_attr(op)[0] as usize;
                (low..low + width).map(|i| bit(*a, i)).collect()
            }
            (OpKind::Concat, _) => {
                let parts = args.iter().rev();
                let bits = parts.flat_map(|a| (0..self.width(*a) as usize).map(|i| bit(*a, i)));
                bits.collect()
            }
            (OpKind::Replicate, [a]) => (0..width).map(|i| bit(*a, i % own)).collect(),
            (OpKind::Zext, [a]) => (0..width)
                .map(|i| if i < own { bit(*a, i) } else { 0 })
                .collect(),
            (OpKind::Sext, [a]) => (0..width).map(|i| bit(*a, i.min(own - 1))).collect(),
            (OpKind::Bitcast, [a]) => (0..width).map(|i| bit(*a, i)).collect(),
            (OpKind::Mux | OpKind::OnehotMux, [sel, data @ ..]) if of(*sel).is_none() => (0..width)
                .map(|i| data.iter().fold(0, |all, a| all | bit(*a, i)))
                .collect(),
            (OpKind::ArrayGet, [a, i]) if of(*i).is_none() => {
                let mut out = vec![0; width];
                for i in 0..own {
                    out[i % width] |= bit(*a, i);
                }
                out
            }
            (OpKind::ArrayInject, [a, i, v]) if of(*i).is_none() => {
                let elem = self.width(*v) as usize;
                (0..width).map(|i| bit(*a, i) | bit(*v, i % elem)).collect()
            }
            (OpKind::Shiftx | OpKind::ShrU | OpKind::ShrS, [a, n]) if of(*n).is_none() => {
                let mut out = from(*a, false);
                out.truncate(width);
                out
            }
            (OpKind::Shl, [a, n]) if of(*n).is_none() => from(*a, true),
            (OpKind::Not, [a]) => (0..width).map(|i| worked(bit(*a, i))).collect(),
            (OpKind::And | OpKind::Or | OpKind::Xor, [a, b]) => (0..width)
                .map(|i| worked(bit(*a, i) | bit(*b, i)))
                .collect(),
            (OpKind::AndR | OpKind::OrR | OpKind::XorR, [a]) => vec![worked(all(*a))],
            // An operation that this has no rule for.
            _ => vec![OPEN; width],
        };
        out.iter().any(|k| *k != 0).then(|| out.into())
    }

    /// The logic that says where `v` has a metavalue. That of a bit with the kind [`OPEN`] says
    /// nothing.
    fn marks(&mut self, v: ValueId, at: Place<'_>) -> R<Marks> {
        let is_done = |ops: &Self, v: ValueId| ops.metas.marks.contains_key(&v);
        self.below(v, is_done, |ops, v, args| {
            let marks = ops.marks_of(v, args, at)?;
            ops.metas.marks.insert(v, marks);
            Ok(())
        })?;
        self.metas.marks.get(&v).copied().ok_or(super::Stop)
    }

    /// See [`Ops::marks`]; those of the operands `args` are known.
    fn marks_of(&mut self, v: ValueId, args: &[ValueId], at: Place<'_>) -> R<Marks> {
        let width = self.width(v);
        let none = self.number(0, width, at)?;
        let Some(kinds) = self.kinds(v).filter(|k| !k.iter().all(|k| *k == OPEN)) else {
            return Ok(Marks {
                meta: none,
                any: none,
            });
        };
        let is_any = |k: &u16| *k != OPEN && k & kind(LOGIC_ANY) != 0;
        if self.fixed(v).is_some() {
            return Ok(Marks {
                meta: self.bits(width, |i| kinds[i as usize] != 0, at)?,
                any: self.bits(width, |i| is_any(&kinds[i as usize]), at)?,
            });
        }
        let of: Vec<Marks> = args.iter().map(|a| self.metas.marks[a]).collect();
        let metas: Vec<ValueId> = of.iter().map(|m| m.meta).collect();
        let meta = self.marked(v, (args, &metas), at)?;
        let any = if kinds.iter().any(is_any) {
            let anys: Vec<ValueId> = of.iter().map(|m| m.any).collect();
            self.marked(v, (args, &anys), at)?
        } else {
            none
        };
        Ok(Marks { meta, any })
    }

    /// The marks of `v` from those of its operands.
    fn marked(
        &mut self,
        v: ValueId,
        (args, marks): (&[ValueId], &[ValueId]),
        at: Place<'_>,
    ) -> R<ValueId> {
        let (op, width) = (self.ir.value_op(v), self.width(v));
        if self.metas.is_sum(v) {
            let all = self.concat(marks, at)?;
            let some = self.nary(OpKind::OrR, &[all], at)?;
            return self.replicate(some, width, at);
        }
        let op_kind = self.ir.op_kind(op);
        match (op_kind, args, marks) {
            (OpKind::Extract, _, [m]) => {
                let low = self.ir.op_attr(op)[0];
                self.extract(*m, low, width, at)
            }
            (OpKind::Concat, ..) => self.concat(marks, at),
            (OpKind::Replicate, _, [m]) => self.replicate(*m, width / self.width(*m), at),
            (OpKind::Zext | OpKind::Sext, _, [m]) => {
                self.resize(*m, width, op_kind == OpKind::Sext, at)
            }
            (OpKind::Mux, [sel, ..], [_, t, f]) => self.mux(*sel, [*t, *f], at),
            (OpKind::OnehotMux, [sel, ..], [_, data @ ..]) => {
                self.value(OpSpec::OnehotMux { sel: *sel, data }, at)
            }
            (OpKind::ArrayGet, [_, i], [m, _]) => self.element(*m, width, *i, at),
            (OpKind::ArrayInject, [_, i, _], [m, _, v]) => {
                self.inject(*m, self.width(*v), (*i, *v), at)
            }
            (OpKind::Shiftx, [_, start], [a, _]) => {
                let (a, start) = (*a, *start);
                self.value(OpSpec::Shiftx { a, start, width }, at)
            }
            (OpKind::Shl | OpKind::ShrU | OpKind::ShrS, [_, n], [m, _]) => {
                self.nary(op_kind, &[*m, *n], at)
            }
            // `'0' and 'X'` is `'0'`, and `'1' or 'X'` is `'1'`.
            (OpKind::And | OpKind::Or, [a, b], [ma, mb]) => {
                let mut sides = Vec::with_capacity(2);
                for (own, [other, its]) in [(*ma, [*b, *mb]), (*mb, [*a, *ma])] {
                    let stays = self.unless(op_kind == OpKind::Or, other, at)?;
                    let stays = self.nary(OpKind::Or, &[stays, its], at)?;
                    sides.push(self.nary(OpKind::And, &[own, stays], at)?);
                }
                self.nary(OpKind::Or, &sides, at)
            }
            (OpKind::Xor, _, _) => self.nary(OpKind::Or, marks, at),
            (OpKind::AndR | OpKind::OrR, [a], [m]) => {
                let decides = self.unless(op_kind == OpKind::AndR, *a, at)?;
                let known = self.not(*m, at)?;
                let decides = self.nary(OpKind::And, &[decides, known], at)?;
                let decides = self.nary(OpKind::OrR, &[decides], at)?;
                let open = self.not(decides, at)?;
                let some = self.nary(OpKind::OrR, &[*m], at)?;
                self.nary(OpKind::And, &[some, open], at)
            }
            (OpKind::XorR, _, [m]) => self.nary(OpKind::OrR, &[*m], at),
            (OpKind::Bitcast | OpKind::Not, _, [m]) => Ok(*m),
            // Every bit of it is open.
            _ => self.number(0, width, at),
        }
    }

    /// `v`, or its inverse if `inverted`.
    fn unless(&mut self, inverted: bool, v: ValueId, at: Place<'_>) -> R<ValueId> {
        if inverted { self.not(v, at) } else { Ok(v) }
    }

    /// Says that `v` is no metavalue, though an operand of its op can be one.
    fn clean(&mut self, v: ValueId) {
        self.metas.clean.insert(v);
    }
}

/// A value that can have a metavalue which the hardware chooses.
pub(super) struct Suspect {
    /// The metavalues that each bit can have.
    kinds: Rc<[u16]>,
    pub(super) marks: Marks,
}

impl Body<'_, '_> {
    /// The metavalues that the bits of `val` can have, if the hardware chooses one.
    fn chosen_kinds(&mut self, val: &Val) -> Option<Rc<[u16]>> {
        let Node::Word(v) = val.node else {
            return None;
        };
        let kinds = self.ops.kinds(v)?;
        let cells = self.ops.cells(v);
        let mut pairs = kinds.iter().zip(&cells);
        pairs.any(|(k, c)| *k != 0 && *c == DRIVEN).then_some(kinds)
    }

    /// Whether `val` can have a metavalue that the hardware chooses.
    pub(super) fn has_choice(&mut self, val: &Val) -> bool {
        self.chosen_kinds(val).is_some()
    }

    /// Refuses `val` in the operation `what` if it can have a metavalue that the hardware chooses,
    /// but for those of `allowed`.
    pub(super) fn no_choice(
        &mut self,
        what: &str,
        val: &Val,
        allowed: &[u8],
        at: Place<'_>,
    ) -> R<()> {
        let allowed = allowed.iter().fold(0, |all, c| all | kind(*c));
        let kinds = self.chosen_kinds(val);
        if kinds.is_some_and(|k| k.iter().any(|k| k & !allowed != 0)) {
            return self.refuse(at, format!("{what} a value that can be a metavalue"));
        }
        Ok(())
    }

    /// Where `val` has a metavalue, if the hardware chooses one.
    pub(super) fn suspect(&mut self, val: &Val, at: Place<'_>) -> R<Option<Suspect>> {
        let (Some(kinds), Node::Word(v)) = (self.chosen_kinds(val), val.node) else {
            return Ok(None);
        };
        if kinds.contains(&OPEN) {
            let text = "operation on a value that an operation with a metavalue can have made";
            return self.refuse(at, text);
        }
        let marks = self.ops.marks(v, at)?;
        Ok(Some(Suspect { kinds, marks }))
    }

    /// Whether one of `vals` has a metavalue now.
    pub(super) fn has_meta_now(&mut self, vals: &[&Val], at: Place<'_>) -> R<Option<ValueId>> {
        let mut some = Vec::new();
        for val in vals {
            if let Some(suspect) = self.suspect(val, at)? {
                some.push(self.ops.nary(OpKind::OrR, &[suspect.marks.meta], at)?);
            }
        }
        Ok(match *some {
            [] => None,
            [one] => Some(one),
            _ => Some(self.ops.nary(OpKind::Or, &some, at)?),
        })
    }

    /// Says that `result` is that of the arithmetic operation `name` on `args`.
    pub(super) fn summed(
        &mut self,
        name: &str,
        args: &[Val],
        result: &Val,
        at: Place<'_>,
    ) -> R<()> {
        let chosen: Vec<&Val> = args.iter().filter(|a| self.has_choice(a)).collect();
        let Node::Word(v) = result.node else {
            return Ok(());
        };
        let mut words = Vec::with_capacity(chosen.len());
        for val in chosen {
            let word = self.word_of(val, at)?;
            if word == v {
                // `abs` of a number that is never negative.
                return self.no_choice(&format!("{name} of"), val, &[], at);
            }
            words.push(word);
        }
        if !words.is_empty() {
            self.ops.metas.sums.insert(v, words.into());
        }
        Ok(())
    }

    /// `v` where `bad` is not set, and zeros elsewhere. The result is no metavalue.
    pub(super) fn without(&mut self, v: ValueId, bad: ValueId, at: Place<'_>) -> R<ValueId> {
        let good = self.ops.not(bad, at)?;
        let good = self.ops.replicate(good, self.ops.width(v), at)?;
        let v = self.ops.nary(OpKind::And, &[v, good], at)?;
        self.ops.clean(v);
        Ok(v)
    }

    /// The condition `equal`, which is false where `bad` is set, or its inverse.
    fn condition(&mut self, is_equal: bool, equal: &Val, bad: ValueId, at: Place<'_>) -> R<Val> {
        let equal = self.word_of(equal, at)?;
        let equal = self.without(equal, bad, at)?;
        let word = self.ops.unless(!is_equal, equal, at)?;
        Ok(self.truth(word))
    }

    /// The predefined `=` or `/=` of two values of one shape, if the hardware chooses a metavalue
    /// of one. A metavalue is equal to itself alone (IEEE 1076-2008 9.2.3).
    pub(super) fn equality_now(
        &mut self,
        is_equal: bool,
        [a, b]: [&Val; 2],
        at: Place<'_>,
    ) -> R<Option<Val>> {
        let suspects = [self.suspect(a, at)?, self.suspect(b, at)?];
        if suspects.iter().all(Option::is_none) {
            return Ok(None);
        }
        let (x, y) = (self.word_of(a, at)?, self.word_of(b, at)?);
        let (kinds_a, kinds_b) = (self.ops.kinds(x), self.ops.kinds(y));
        let mut is_same = false;
        if let (Some(kinds_a), Some(kinds_b)) = (kinds_a, kinds_b) {
            let both = || (kinds_a.iter().zip(&*kinds_b)).filter(|(a, b)| **a != 0 && **b != 0);
            is_same = both().any(|(a, b)| a & b != 0);
            let is_one = both().all(|(a, b)| (a | b).is_power_of_two());
            let is_static = self.odd_cells(a).is_some() || self.odd_cells(b).is_some();
            if is_same && (!is_one || is_static) {
                let text = "comparison of two values that can have the same metavalue";
                return self.refuse(at, text);
            }
        }
        if !is_same {
            let equal = self.equal_bits(true, [x, y], at)?;
            let bad = self.has_meta_now(&[a, b], at)?.ok_or(super::Stop)?;
            return self.condition(is_equal, &equal, bad, at).map(Some);
        }
        // Each place has one metavalue at most, so the two are equal where both have it.
        let [Some(a), Some(b)] = suspects.map(|s| s.map(|s| s.marks.meta)) else {
            return Err(super::Stop);
        };
        let mut sides = [x, y];
        for (side, meta) in sides.iter_mut().zip([a, b]) {
            let known = self.ops.not(meta, at)?;
            *side = self.ops.nary(OpKind::And, &[*side, known], at)?;
        }
        let equal = self.ops.icmp(Pred::Eq, sides, at)?;
        let bad = self.ops.icmp(Pred::Ne, [a, b], at)?;
        let equal = self.truth(equal);
        self.condition(is_equal, &equal, bad, at).map(Some)
    }

    /// `std_match`, or a matching relation if not `is_function`, of two values with the same number
    /// of bits, if the hardware chooses a metavalue of one. `free` has the places where a static
    /// `'-'` is, and no other static metavalue is in the values.
    pub(super) fn matching_now(
        &mut self,
        (is_equal, is_function): (bool, bool),
        [a, b]: [&Val; 2],
        free: impl Fn(u32) -> bool,
        at: Place<'_>,
    ) -> R<Option<Val>> {
        let suspects = [self.suspect(a, at)?, self.suspect(b, at)?];
        let suspects: Vec<Suspect> = suspects.into_iter().flatten().collect();
        if suspects.is_empty() {
            return Ok(None);
        }
        let is_other = |k: &u16| k & !kind(LOGIC_ANY) != 0;
        let has_other = suspects.iter().any(|s| s.kinds.iter().any(is_other));
        if has_other && !is_function {
            // The result is `'X'`, unless another element decides it.
            let text = "matching relation with a value that can be a metavalue other than '-'";
            return self.refuse(at, text);
        }
        let width = a.shape.width();
        let mut kept = self.ops.bits(width, |i| !free(i), at)?;
        for suspect in &suspects {
            let other = self.ops.not(suspect.marks.any, at)?;
            kept = self.ops.nary(OpKind::And, &[kept, other], at)?;
        }
        let mut sides = [self.word_of(a, at)?, self.word_of(b, at)?];
        for side in &mut sides {
            *side = self.ops.nary(OpKind::And, &[*side, kept], at)?;
        }
        let equal = self.ops.icmp(Pred::Eq, sides, at)?;
        let equal = self.truth(equal);
        let mut bad = Vec::with_capacity(2);
        for suspect in &suspects {
            let here = self
                .ops
                .nary(OpKind::And, &[suspect.marks.meta, kept], at)?;
            bad.push(self.ops.nary(OpKind::OrR, &[here], at)?);
        }
        let bad = match *bad {
            [one] => one,
            _ => self.ops.nary(OpKind::Or, &bad, at)?,
        };
        self.condition(is_equal, &equal, bad, at).map(Some)
    }
}
