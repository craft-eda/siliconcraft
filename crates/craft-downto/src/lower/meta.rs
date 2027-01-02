//! The metavalues of a value that the hardware chooses among static ones.
//!
//! An element of a constant table at a moving index, a moving slice of one and the result of a
//! choice can be a metavalue for some inputs. Its bits are undefined, so an operation that looks
//! at the values of the type cannot read it from them. [`Ops::kinds`] says which metavalues each
//! bit can have, and [`Ops::marks`] makes the logic that says where there is one now. The marks
//! themselves and the results of [`Body::verdict`] are no metavalues, whatever they are made from.

use craft_word::{OpKind, OpSpec, Pred, ValueId};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::R;
use super::emit::{DRIVEN, Ops, Place, Put};
use super::expr::{Node, Val};
use super::kinds::{Kinds, Known, OPEN, kind};
use super::unit::Body;
use crate::vhdl::LOGIC_ANY;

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
    pub(super) kinds: Known,
    /// Zeros, by their number.
    zeros: BTreeMap<u32, ValueId>,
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
        if let Some(put) = self.put_in(v) {
            return vec![put.base, put.new];
        }
        let op = self.ir.value_op(v);
        match self.ir.op_kind(op) {
            OpKind::Extract
            | OpKind::Concat
            | OpKind::Replicate
            | OpKind::Zext
            | OpKind::Sext
            | OpKind::Bitcast
            | OpKind::Freeze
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
    pub(super) fn below(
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

    /// The logic that says where `v` has a metavalue. That of a bit with the kind [`OPEN`] says
    /// nothing. [`Ops::kinds`] was called for `v`.
    fn marks(&mut self, v: ValueId, at: Place<'_>) -> R<Marks> {
        let is_done = |ops: &Self, v: ValueId| {
            ops.metas.marks.contains_key(&v) || ops.metas.kinds.get(v).is_none()
        };
        self.below(v, is_done, |ops, v, args| {
            let marks = ops.marks_of(v, args, at)?;
            ops.metas.clean.extend([marks.meta, marks.any]);
            ops.metas.marks.insert(v, marks);
            Ok(())
        })?;
        self.marks_at(v, at)
    }

    /// The marks of `v` that are made, which are zeros if it can have no metavalue.
    fn marks_at(&mut self, v: ValueId, at: Place<'_>) -> R<Marks> {
        if let Some(marks) = self.metas.marks.get(&v) {
            return Ok(*marks);
        }
        let zero = self.zeros(self.width(v), at)?;
        Ok(Marks {
            meta: zero,
            any: zero,
        })
    }

    /// The one constant of `width` zeros.
    fn zeros(&mut self, width: u32, at: Place<'_>) -> R<ValueId> {
        if let Some(zeros) = self.metas.zeros.get(&width) {
            return Ok(*zeros);
        }
        let zeros = self.number(0, width, at)?;
        self.metas.zeros.insert(width, zeros);
        Ok(zeros)
    }

    /// See [`Ops::marks`]; those of the operands `args` are made.
    fn marks_of(&mut self, v: ValueId, args: &[ValueId], at: Place<'_>) -> R<Marks> {
        let kinds = self.metas.kinds.get(v).ok_or(super::Stop)?.clone();
        let mut of = Vec::with_capacity(args.len());
        for a in args {
            of.push(self.marks_at(*a, at)?);
        }
        let mut made = |is_in: &dyn Fn(u16) -> bool, of: Vec<ValueId>| {
            if self.fixed(v).is_some() {
                let sets: Vec<bool> = kinds.iter().map(is_in).collect();
                return self.bits(self.width(v), |i| sets[i as usize], at);
            }
            self.marked(v, (args, &of), at)
        };
        let meta = made(&|k| k != 0, of.iter().map(|m| m.meta).collect())?;
        let any = if kinds.all == kind(LOGIC_ANY) {
            meta
        } else if kinds.all & kind(LOGIC_ANY) != 0 {
            let of = of.iter().map(|m| m.any).collect();
            made(&|k| k & kind(LOGIC_ANY) != 0, of)?
        } else {
            self.zeros(self.width(v), at)?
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
        if let (Some(&put), [base, new]) = (self.put_in(v), marks) {
            let (base, new) = (*base, *new);
            return self.put(Put { base, new, ..put }, at);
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
            (OpKind::Bitcast | OpKind::Freeze | OpKind::Not, _, [m]) => Ok(*m),
            // Every bit of it is open.
            _ => self.zeros(width, at),
        }
    }

    /// `v`, or its inverse if `inverted`.
    fn unless(&mut self, inverted: bool, v: ValueId, at: Place<'_>) -> R<ValueId> {
        if inverted { self.not(v, at) } else { Ok(v) }
    }
}

const fn equality(is_equal: bool) -> Pred {
    if is_equal { Pred::Eq } else { Pred::Ne }
}

/// A value that can have a metavalue which the hardware chooses.
pub(super) struct Suspect {
    /// The metavalues that each bit can have.
    kinds: Kinds,
    pub(super) marks: Marks,
}

impl Body<'_, '_> {
    /// The metavalues that the bits of `val` can have, if the hardware chooses one.
    fn chosen_kinds(&mut self, val: &Val) -> Option<Kinds> {
        let Node::Word(v) = val.node else {
            return None;
        };
        let kinds = self.ops.kinds(v)?;
        let cells = self.ops.cells(v);
        let is_chosen = (kinds.iter().zip(&cells)).any(|(k, c)| k != 0 && *c == DRIVEN);
        is_chosen.then_some(kinds)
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
        if kinds.is_some_and(|k| k.all & !allowed != 0) {
            return self.refuse(at, format!("{what} a value that can be a metavalue"));
        }
        Ok(())
    }

    /// Where `val` has a metavalue, if the hardware chooses one.
    pub(super) fn suspect(&mut self, val: &Val, at: Place<'_>) -> R<Option<Suspect>> {
        let (Some(kinds), Node::Word(v)) = (self.chosen_kinds(val), val.node) else {
            return Ok(None);
        };
        if kinds.all == OPEN {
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

    /// `result` of an arithmetic operation on `args`, which is `'X'` in each element for a
    /// metavalue in one of them.
    pub(super) fn summed(&mut self, args: &[Val], result: Val, at: Place<'_>) -> R<Val> {
        let Node::Word(mut v) = result.node else {
            return Ok(result);
        };
        let mut words = Vec::with_capacity(args.len());
        for val in args {
            if self.has_choice(val) {
                words.push(self.word_of(val, at)?);
            }
        }
        if words.is_empty() {
            return Ok(result);
        }
        if words.contains(&v) {
            // `abs` of a number that is never negative.
            v = self.ops.stand_in(v, at)?;
        }
        self.ops.metas.sums.insert(v, words.into());
        let node = Node::Word(v);
        Ok(Val { node, ..result })
    }

    /// What an operation that looks at a value gives: `v`, or `if_meta` in each bit while `bad`
    /// says that there is a metavalue. The result is no metavalue. Each such operation ends here.
    pub(super) fn verdict(
        &mut self,
        v: ValueId,
        (bad, if_meta): (Option<ValueId>, bool),
        at: Place<'_>,
    ) -> R<ValueId> {
        let Some(bad) = bad else {
            return Ok(v);
        };
        let side = self.ops.unless(!if_meta, bad, at)?;
        let side = self.ops.replicate(side, self.ops.width(v), at)?;
        let kind = if if_meta { OpKind::Or } else { OpKind::And };
        let v = self.ops.nary(kind, &[v, side], at)?;
        self.ops.metas.clean.insert(v);
        Ok(v)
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
            let both = || (kinds_a.iter().zip(kinds_b.iter())).filter(|(a, b)| *a != 0 && *b != 0);
            is_same = both().any(|(a, b)| a & b != 0);
            let is_one = both().all(|(a, b)| (a | b).is_power_of_two());
            let is_static = self.odd_cells(a).is_some() || self.odd_cells(b).is_some();
            if is_same && (!is_one || is_static) {
                let text = "comparison of two values that can have the same metavalue";
                return self.refuse(at, text);
            }
        }
        if !is_same {
            let equal = self.equal_bits(is_equal, [x, y], at)?;
            let equal = self.word_of(&equal, at)?;
            let bad = self.has_meta_now(&[a, b], at)?;
            let word = self.verdict(equal, (bad, !is_equal), at)?;
            return Ok(Some(self.truth(word)));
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
        let equal = self.ops.icmp(equality(is_equal), sides, at)?;
        let bad = self.ops.icmp(Pred::Ne, [a, b], at)?;
        let word = self.verdict(equal, (Some(bad), !is_equal), at)?;
        Ok(Some(self.truth(word)))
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
        let is_other = |s: &Suspect| s.kinds.all & !kind(LOGIC_ANY) != 0;
        let has_other = suspects.iter().any(is_other);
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
        let equal = self.ops.icmp(equality(is_equal), sides, at)?;
        let mut bad = None;
        for suspect in suspects.iter().filter(|s| is_other(s)) {
            let here = [suspect.marks.meta, kept];
            let here = self.ops.nary(OpKind::And, &here, at)?;
            let here = self.ops.nary(OpKind::OrR, &[here], at)?;
            bad = Some(match bad {
                None => here,
                Some(bad) => self.ops.nary(OpKind::Or, &[bad, here], at)?,
            });
        }
        let word = self.verdict(equal, (bad, !is_equal), at)?;
        Ok(Some(self.truth(word)))
    }
}
