//! Slices whose bounds depend on values, with a width that does not.

use downto::design::{
    BinaryOp, Callee, Direction, DynamicRange, ExprId, Operation, Range, UnaryOp,
};
use downto::design::{Call, ExprKind as DesignKind};
use sc_word::OpSpec;
use std::collections::BTreeMap;

use super::R;
use super::emit::Place;
use super::expr::{Copied, Node, Val};
use super::shape::Shape;
use super::unit::{Body, design_kind};
use crate::vhdl::Dim;

/// The most operands that [`Body::sum`] looks at.
const LOOK: usize = 256;

/// A sum: how often each expression is in it, and the constant.
struct Sum {
    times: BTreeMap<usize, i64>,
    constant: i64,
}

impl Sum {
    fn add(&mut self, id: ExprId, times: i64) -> Option<()> {
        let count = self.times.entry(id.index()).or_insert(0);
        *count = count.checked_add(times)?;
        Some(())
    }

    /// Whether the sum less `base` is a multiple of `by`, whatever values the expressions have.
    fn is_multiple(&self, by: i64, base: i64) -> bool {
        let mut times = self.times.values();
        times.all(|n| n % by == 0) && (self.constant % by - base % by) % by == 0
    }
}

impl Body<'_, '_> {
    /// The elements of `val` in `range`. A bound outside the array is an error (IEEE 1076-2008
    /// 8.5), and the bits are undefined then.
    pub(super) fn slice_at(
        &mut self,
        val: &Val,
        range: &DynamicRange,
        copied: Copied,
        at: Place<'_>,
    ) -> R<Val> {
        let DynamicRange::Bounds {
            left,
            direction,
            right,
        } = *range
        else {
            return self.refuse(at, "slice with the index range of a value");
        };
        let (from, to) = (self.get(left)?, self.get(right)?);
        if let (Some(left), Some(right)) = (self.number(left, at), self.number(right, at)) {
            let range = Range {
                left,
                direction,
                right,
            };
            return self.slice(val, &range, at);
        }
        let (high, low) = match direction {
            Direction::To => (right, left),
            Direction::Downto => (left, right),
        };
        // What both bounds have as often drops out of their distance.
        let span = self.sum(&[(high, 1), (low, -1)], at);
        let Some(span) = span.filter(|s| s.times.values().all(|n| *n == 0)) else {
            return self.refuse(at, "slice whose width depends on values");
        };
        let (Some(dim), Some(element)) = (val.shape.dim(), val.shape.element()) else {
            return self.refuse(at, "slice of a value that is no array");
        };
        if copied > Copied::Nothing {
            self.no_off(val, at)?;
        }
        // A slice without elements is no error, wherever it is.
        let len = span.constant.saturating_add(1).max(0);
        let len = match u32::try_from(len) {
            Ok(len) if len <= dim.len => len,
            _ => return self.refuse(at, "slice that is longer than the array"),
        };
        let part = Dim {
            right: i32::try_from(dim.index(len.saturating_sub(1))).unwrap_or(dim.right),
            len,
            ..dim
        };
        let Some((_, shape)) = val.shape.slice(part) else {
            return self.refuse(at, "slice outside the array");
        };
        let loose = |val: Val| Val { loose: true, ..val };
        if len == 0 {
            return Ok(loose(Val::new(Node::Null, shape)));
        }
        self.firm(val, at)?;
        // An array of one element has no direction here, and its slice is all of it.
        if dim.len > 1 && (dim.left < dim.right) != (direction == Direction::To) {
            return self.refuse(at, "slice with the other direction than the array");
        }
        if len == dim.len || shape.width() == 0 {
            return Ok(loose(Val::new(val.node, shape)));
        }
        let (lowest, id) = match &*val.shape {
            Shape::Vector { .. } => (&to, right),
            _ => (&from, left),
        };
        let place = self.place_in(&val.shape, dim, lowest, at)?;
        let (base, _) = val.shape.origin(dim);
        let is_row = len.is_power_of_two()
            && dim.len.is_multiple_of(len)
            && self
                .sum(&[(id, 1)], at)
                .is_some_and(|s| s.is_multiple(len.into(), base));
        let word = self.word_of(val, at)?;
        let width = shape.width();
        let part = if is_row {
            // The array is one of such slices, and the start has the place of one of them above
            // its zeros. The synthesis makes less logic of it than of a shift.
            let zeros = len.ilog2();
            let count = self.ops.width(place) - zeros;
            let place = self.ops.extract(place, zeros, count, at)?;
            self.ops.element(word, width, place, at)?
        } else {
            let a = word;
            let start = self.ops.times(place, element.width(), at)?;
            self.ops.value(OpSpec::Shiftx { a, start, width }, at)?
        };
        Ok(loose(self.val(part, shape)))
    }

    /// The sum of integer expressions, each as often as it says. An integer never wraps
    /// (IEEE 1076-2008 5.2.3.1), so it is that of their operands.
    fn sum(&mut self, of: &[(ExprId, i64)], at: Place<'_>) -> Option<Sum> {
        let mut sum = Sum {
            times: BTreeMap::new(),
            constant: 0,
        };
        let word = self.word;
        let mut todo = of.to_vec();
        for _ in 0..LOOK {
            let Some((id, times)) = todo.pop() else {
                return Some(sum);
            };
            if let Some(number) = self.number(id, at) {
                sum.constant = sum.constant.checked_add(number.checked_mul(times)?)?;
                continue;
            }
            match design_kind(&word.exprs[id.index()].kind) {
                Some(DesignKind::Convert(a) | DesignKind::Qualify(a)) => todo.push((*a, times)),
                Some(DesignKind::Call(call)) => match (&call.callee, operands(call)) {
                    (Callee::Operation(Operation::Binary(BinaryOp::Add)), [Some(a), Some(b)]) => {
                        todo.extend([(a, times), (b, times)]);
                    }
                    (Callee::Operation(Operation::Binary(BinaryOp::Sub)), [Some(a), Some(b)]) => {
                        todo.extend([(a, times), (b, times.checked_neg()?)]);
                    }
                    (Callee::Operation(Operation::Binary(BinaryOp::Mul)), [Some(a), Some(b)]) => {
                        match (self.number(a, at), self.number(b, at)) {
                            (Some(by), _) => todo.push((b, times.checked_mul(by)?)),
                            (_, Some(by)) => todo.push((a, times.checked_mul(by)?)),
                            _ => sum.add(id, times)?,
                        }
                    }
                    (Callee::Operation(Operation::Unary(UnaryOp::Minus)), [Some(a), None]) => {
                        todo.push((a, times.checked_neg()?));
                    }
                    _ => sum.add(id, times)?,
                },
                _ => sum.add(id, times)?,
            }
        }
        None
    }

    /// The number that an integer expression is, also as the value of a signal that nothing drives.
    fn number(&mut self, id: ExprId, at: Place<'_>) -> Option<i64> {
        let val = self.get(id).ok()?;
        let val = match val.node {
            Node::Number(_) | Node::Null => val,
            _ => {
                let word = self.word_of(&val, at).ok()?;
                self.val(word, val.shape)
            }
        };
        match val.node {
            Node::Number(number) => Some(number),
            _ => None,
        }
    }
}

fn operands(call: &Call) -> [Option<ExprId>; 2] {
    let operand = |i: usize| call.arguments.get(i).copied().flatten();
    [operand(0), operand(1)]
}
