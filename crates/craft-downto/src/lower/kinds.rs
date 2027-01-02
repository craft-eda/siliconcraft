//! The metavalues that each bit of a value can have.
//!
//! [`Ops::kinds`] follows the ops that made the value. It ends at the placeholder of a signal: a
//! metavalue that is assigned is free (IEEE 1076-2008 16.8.2.4.9). The casts of a table, the
//! choices of it and the writes to it at moving indexes share the sets of its bits, so each of
//! them, and each read, costs the width of one element.

use craft_word::{OpKind, ValueId};
use std::collections::BTreeMap;
use std::rc::Rc;

use super::R;
use super::emit::{Ops, is_meta};
use crate::vhdl::{LOGIC_UNKNOWN, LOGIC_UNSET};

/// Any metavalue, by an operation that [`Ops::marks`] has no logic for.
pub(super) const OPEN: u16 = u16::MAX;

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

/// The metavalues that each bit of a value can have. One bit can have any.
#[derive(Clone, Debug)]
pub(super) struct Kinds {
    /// The value that `bits` was made for, which stands for them.
    of: ValueId,
    /// A set for each bit, the lowest first.
    bits: Rc<[u16]>,
    /// What writes at moving indexes add: a set for each bit of an element, in every element.
    written: Option<Rc<[u16]>>,
    /// The metavalues of all the bits.
    pub(super) all: u16,
}

impl Kinds {
    fn new(of: ValueId, bits: Rc<[u16]>) -> Option<Self> {
        let all = bits.iter().fold(0, |all, k| all | k);
        let written = None;
        (all != 0).then_some(Self {
            of,
            bits,
            written,
            all,
        })
    }

    fn get(&self, i: usize) -> u16 {
        let written = self.written.as_ref().map_or(0, |w| w[i % w.len()]);
        self.bits[i] | written
    }

    /// The sets, that of the lowest bit first.
    pub(super) fn iter(&self) -> impl Iterator<Item = u16> + '_ {
        (0..self.bits.len()).map(|i| self.get(i))
    }

    /// These with `new` in every element, for the value `v`.
    fn write(&self, v: ValueId, new: &Rc<[u16]>) -> Option<Self> {
        let written = match &self.written {
            None => Rc::clone(new),
            Some(old) if old == new => Rc::clone(old),
            Some(old) if old.len() == new.len() => {
                old.iter().zip(&**new).map(|(a, b)| a | b).collect()
            }
            Some(_) => {
                let bits = self.iter().enumerate();
                return Self::new(v, bits.map(|(i, k)| k | new[i % new.len()]).collect());
            }
        };
        Some(Self {
            all: written.iter().fold(self.all, |all, k| all | k),
            written: Some(written),
            ..self.clone()
        })
    }

    /// Those of the value `v` of `width` bits: `old` with `new` in every element.
    fn written(v: ValueId, width: usize, old: Option<&Self>, new: &Rc<[u16]>) -> Option<Self> {
        let none = || Self {
            of: v,
            bits: vec![0; width].into(),
            written: None,
            all: 0,
        };
        old.cloned().unwrap_or_else(none).write(v, new)
    }

    /// Those of the value `v`, which has the bits of one of the two.
    fn either(&self, v: ValueId, other: &Self) -> Option<Self> {
        if self.of == other.of {
            return match &other.written {
                None => Some(self.clone()),
                Some(written) => self.write(v, written),
            };
        }
        Self::new(
            v,
            self.iter().zip(other.iter()).map(|(a, b)| a | b).collect(),
        )
    }
}

/// What [`Ops::kinds`] knows.
#[derive(Default)]
pub(super) struct Known {
    /// Nothing for a value that can have no metavalue.
    of: BTreeMap<ValueId, Option<Kinds>>,
    /// The sets of a table over all its elements, by the value that stands for it and the width of
    /// an element.
    elements: BTreeMap<(ValueId, usize), Kinds>,
    /// For each bit of a value those of the bits from it up.
    above: BTreeMap<ValueId, Rc<[u16]>>,
}

impl Known {
    /// Those of `v`, if [`Ops::kinds`] was called for a value that it is in.
    pub(super) fn get(&self, v: ValueId) -> Option<&Kinds> {
        self.of.get(&v)?.as_ref()
    }
}

/// For each bit of an element of `width` bits the sets `of` of it in any element.
fn of_element(of: impl Iterator<Item = u16>, width: usize) -> Rc<[u16]> {
    let mut out = vec![0; width];
    for (i, k) in of.enumerate() {
        out[i % width] |= k;
    }
    out.into()
}

/// For each bit what the bits from it up, or those up to it, can bring there.
fn reach(kinds: &Kinds, up: bool) -> Rc<[u16]> {
    let mut out: Vec<u16> = kinds.iter().collect();
    let mut sum = 0;
    let mut add = |k: &mut u16| {
        sum |= *k;
        *k = sum;
    };
    if up {
        out.iter_mut().for_each(&mut add);
    } else {
        out.iter_mut().rev().for_each(&mut add);
    }
    out.into()
}

impl Ops<'_> {
    /// The metavalues that the bits of `v` can have, if one can have any.
    pub(super) fn kinds(&mut self, v: ValueId) -> Option<Kinds> {
        if !self.has_odd() {
            return None;
        }
        let is_done = |ops: &Self, v: ValueId| ops.metas.kinds.of.contains_key(&v);
        let done = self.below(v, is_done, |ops, v, args| -> R<()> {
            let kinds = ops.kinds_of(v, args);
            ops.metas.kinds.of.insert(v, kinds);
            Ok(())
        });
        done.ok()?;
        self.metas.kinds.get(v).cloned()
    }

    /// See [`Ops::kinds`]; those of the operands `args` are known.
    fn kinds_of(&mut self, v: ValueId, args: &[ValueId]) -> Option<Kinds> {
        let width = self.width(v) as usize;
        if let Some(cells) = self.fixed(v) {
            if !cells.iter().any(|c| is_meta(*c)) {
                return None;
            }
            let kinds = cells.iter().map(|c| if is_meta(*c) { kind(*c) } else { 0 });
            return Kinds::new(v, kinds.collect());
        }
        let of: Vec<Option<Kinds>> = args
            .iter()
            .map(|a| self.metas.kinds.get(*a).cloned())
            .collect();
        let all = of.iter().flatten().fold(0, |all, k| all | k.all);
        if all == 0 {
            return None;
        }
        if self.metas.is_sum(v) {
            let all = if all == OPEN {
                OPEN
            } else {
                kind(LOGIC_UNKNOWN)
            };
            return Kinds::new(v, vec![all; width].into());
        }
        if let (Some(put), [base, new]) = (self.put_in(v), &*of) {
            let Some(new) = new else {
                return base.clone();
            };
            let new = of_element(new.iter(), put.elem as usize);
            return Kinds::written(v, width, base.as_ref(), &new);
        }
        let op = self.ir.value_op(v);
        let widths: Vec<usize> = args.iter().map(|a| self.width(*a) as usize).collect();
        let op_kind = self.ir.op_kind(op);
        // The bit `i` of an operand.
        let bit = |a: &Option<Kinds>, i: usize| a.as_ref().map_or(0, |k| k.get(i));
        let bits: Rc<[u16]> = match (op_kind, &*of) {
            (OpKind::Extract, [a]) => {
                let low = self.ir.op_attr(op)[0] as usize;
                (low..low + width).map(|i| bit(a, i)).collect()
            }
            (OpKind::Concat, _) => {
                let parts = of.iter().zip(&widths).rev();
                parts
                    .flat_map(|(a, n)| (0..*n).map(move |i| bit(a, i)))
                    .collect()
            }
            (OpKind::Replicate, [a]) => (0..width).map(|i| bit(a, i % widths[0])).collect(),
            (OpKind::Zext, [a]) => (0..width)
                .map(|i| if i < widths[0] { bit(a, i) } else { 0 })
                .collect(),
            (OpKind::Sext, [a]) => (0..width).map(|i| bit(a, i.min(widths[0] - 1))).collect(),
            (OpKind::Bitcast | OpKind::Freeze, [a]) => return a.clone(),
            (OpKind::Mux | OpKind::OnehotMux, [None, data @ ..]) => {
                let mut data = data.iter().flatten();
                let first = data.next()?.clone();
                return data.try_fold(first, |all, a| all.either(v, a));
            }
            (OpKind::ArrayGet, [Some(a), None]) => return self.element_kinds(v, a),
            (OpKind::ArrayInject, [a, None, new]) => {
                let Some(new) = new else {
                    return a.clone();
                };
                return Kinds::written(v, width, a.as_ref(), &new.iter().collect());
            }
            (OpKind::Shiftx, [Some(a), None]) => {
                let above = self.kinds_above(a);
                above[..width].into()
            }
            (OpKind::ShrU | OpKind::ShrS, [Some(a), None]) => reach(a, false),
            (OpKind::Shl, [Some(a), None]) => reach(a, true),
            (OpKind::Not, [a]) => (0..width).map(|i| worked(bit(a, i))).collect(),
            (OpKind::And | OpKind::Or | OpKind::Xor, [a, b]) => {
                (0..width).map(|i| worked(bit(a, i) | bit(b, i))).collect()
            }
            (OpKind::AndR | OpKind::OrR | OpKind::XorR, [_]) => [worked(all)].into(),
            // An operation that this has no rule for.
            _ => vec![OPEN; width].into(),
        };
        Kinds::new(v, bits)
    }

    /// Those of `v`, an element of the table with the sets `table` at a moving index.
    fn element_kinds(&mut self, v: ValueId, table: &Kinds) -> Option<Kinds> {
        let width = self.width(v) as usize;
        let written = match &table.written {
            Some(w) if w.len() != width => return Kinds::new(v, of_element(table.iter(), width)),
            written => written.as_ref(),
        };
        let key = (table.of, width);
        let kinds = self.metas.kinds.elements.entry(key);
        let kinds = kinds.or_insert_with(|| Kinds {
            of: v,
            bits: of_element(table.bits.iter().copied(), width),
            written: None,
            all: table.bits.iter().fold(0, |all, k| all | k),
        });
        match written {
            Some(written) => kinds.write(v, written),
            None => Some(kinds.clone()),
        }
    }

    /// For each bit those of the bits from it up, of a value with the sets `kinds`.
    fn kinds_above(&mut self, kinds: &Kinds) -> Rc<[u16]> {
        if kinds.written.is_some() {
            return reach(kinds, false);
        }
        let above = self.metas.kinds.above.entry(kinds.of);
        Rc::clone(above.or_insert_with(|| reach(kinds, false)))
    }
}
