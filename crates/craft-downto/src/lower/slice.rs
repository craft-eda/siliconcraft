//! Slices whose bounds depend on values, with a width that does not.

use craft_word::{OpSpec, ValueId};
use downto::design::{
    BinaryOp, Callee, Direction, DynamicRange, ExprId, ExprKind as DesignKind, Operation, Range,
    UnaryOp,
};
use std::collections::BTreeMap;
use std::rc::Rc;

use super::R;
use super::emit::Place;
use super::expr::{Copied, Node, Val};
use super::shape::Shape;
use super::unit::{Body, design_kind};
use crate::vhdl::Dim;

/// The most sums and products that [`Body::difference`] takes apart for one slice. Without it, a
/// unit with many slices that each have two long sums of their own would cost the product of both.
const LOOK: usize = 1024;

/// The operands of a sum with the number that each is multiplied by.
type Terms = [Option<(ExprId, i64)>; 2];

/// Expressions that are added up: how often each one is in the sum, and the numbers in it.
#[derive(Default)]
struct Sum {
    times: BTreeMap<ExprId, i64>,
    constant: i64,
}

/// Where the elements of a slice are in an array.
pub(super) enum Window {
    /// Elements that do not depend on values.
    Static(Range),
    /// Those from this bit up, in a value of the shape. Without a start it is all of the array, or
    /// nothing that has a bit.
    From(Option<ValueId>, Rc<Shape>),
}

/// The bound of a slice of a value with this shape that is in its lowest bits.
fn lowest(shape: &Shape, [left, right]: [ExprId; 2]) -> ExprId {
    match shape {
        Shape::Vector { .. } => right,
        _ => left,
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
        let (left, direction, right) = self.bounds(range, at)?;
        let (high, low) = match direction {
            Direction::To => (right, left),
            Direction::Downto => (left, right),
        };
        // A slice without elements is no error, wherever it is.
        let len = self.difference(high, low, at)?.saturating_add(1).max(0);
        let len = u32::try_from(len).unwrap_or(u32::MAX);
        let (start, shape) = match self.window(val, range, len, at)? {
            Window::Static(range) => return self.slice(val, &range, at),
            Window::From(start, shape) => (start, shape),
        };
        if copied > Copied::Nothing {
            self.no_off(val, at)?;
        }
        let part = match start {
            None => Val::new(val.node, shape),
            Some(start) => {
                let (a, width) = (self.word_of(val, at)?, shape.width());
                let part = self.ops.value(OpSpec::Shiftx { a, start, width }, at)?;
                self.val(part, shape)
            }
        };
        Ok(Val {
            loose: true,
            ..part
        })
    }

    fn bounds(&mut self, range: &DynamicRange, at: Place<'_>) -> R<(ExprId, Direction, ExprId)> {
        match *range {
            DynamicRange::Bounds {
                left,
                direction,
                right,
            } => Ok((left, direction, right)),
            DynamicRange::Attribute { .. } => {
                self.refuse(at, "slice with the index range of a value")
            }
        }
    }

    /// Where the slice `range` of `val` is, which has `len` elements. A slice that is read and one
    /// that is written are found in the same way.
    pub(super) fn window(
        &mut self,
        val: &Val,
        range: &DynamicRange,
        len: u32,
        at: Place<'_>,
    ) -> R<Window> {
        let (left, direction, right) = self.bounds(range, at)?;
        // One bound and the length say where the other one is.
        let span = match direction {
            Direction::To => i64::from(len) - 1,
            Direction::Downto => 1 - i64::from(len),
        };
        let known = match self.number(left, at) {
            Some(left) => Some(left),
            None => self.number(right, at).map(|right| right - span),
        };
        if let Some(left) = known {
            return Ok(Window::Static(Range {
                left,
                direction,
                right: left + span,
            }));
        }
        let (Some(dim), Some(element)) = (val.shape.dim(), val.shape.element()) else {
            return self.refuse(at, "slice of a value that is no array");
        };
        if len > dim.len {
            return self.refuse(at, "slice that is longer than the array");
        }
        let part = Dim {
            right: i32::try_from(dim.index(len.saturating_sub(1))).unwrap_or(dim.right),
            len,
            ..dim
        };
        let Some((_, shape)) = val.shape.slice(part) else {
            return self.refuse(at, "slice outside the array");
        };
        if len == 0 {
            return Ok(Window::From(None, shape));
        }
        self.firm(val, at)?;
        // An array of one element has no direction here, and its slice is all of it.
        if dim.len > 1 && (dim.left < dim.right) != (direction == Direction::To) {
            return self.refuse(at, "slice with the other direction than the array");
        }
        if len == dim.len || shape.width() == 0 {
            return Ok(Window::From(None, shape));
        }
        let lowest = self.get(lowest(&val.shape, [left, right]))?;
        let place = self.place_in(&val.shape, dim, &lowest, at)?;
        let start = self.ops.times(place, element.width(), at)?;
        Ok(Window::From(Some(start), shape))
    }

    /// How many elements the slice `range` of `val` starts past a multiple of `len`, if that does
    /// not depend on values.
    pub(super) fn turn(
        &mut self,
        val: &Val,
        range: &DynamicRange,
        len: u32,
        at: Place<'_>,
    ) -> R<Option<u32>> {
        let (left, _, right) = self.bounds(range, at)?;
        let Some(dim) = val.shape.dim() else {
            return Ok(None);
        };
        let (by, lowest) = (i64::from(len), lowest(&val.shape, [left, right]));
        let mut sum = Sum::default();
        let mut added = self.add(&mut sum, [Some((lowest, 1)), None], 1, at);
        for _ in 0..LOOK {
            if added.is_none() {
                break;
            }
            let Some((id, times)) = sum.times.pop_last() else {
                let (base, is_up) = val.shape.origin(dim);
                let past = sum.constant.rem_euclid(by) - base.rem_euclid(by);
                let past = if is_up { past } else { -past };
                return Ok(u32::try_from(past.rem_euclid(by)).ok());
            };
            if times % by == 0 {
                continue;
            }
            let Some(terms) = self.terms(id, at) else {
                break;
            };
            added = self.add(&mut sum, terms, times, at);
        }
        Ok(None)
    }

    /// `high - low`, when it does not depend on values. An integer never wraps
    /// (IEEE 1076-2008 5.2.3.1), so a sum is that of its operands.
    ///
    /// Operands stand before their users, so the last expression of the sum is taken apart first.
    /// All uses of an expression have met then, and what both bounds use as often is gone before
    /// it is looked at.
    fn difference(&mut self, high: ExprId, low: ExprId, at: Place<'_>) -> R<i64> {
        const LIMIT: &str = "slice with bounds of too many terms";
        let mut sum = Sum::default();
        let all = [(high, 1), (low, -1)].map(Some);
        if self.add(&mut sum, all, 1, at).is_none() {
            return self.refuse(at, LIMIT);
        }
        for _ in 0..LOOK {
            let Some((id, times)) = sum.times.pop_last() else {
                return Ok(sum.constant);
            };
            let Some(terms) = self.terms(id, at) else {
                return self.refuse(at, "slice whose width depends on values");
            };
            if self.add(&mut sum, terms, times, at).is_none() {
                break;
            }
        }
        self.refuse(at, LIMIT)
    }

    /// Adds `terms`, all of them `times` as often, to `sum`. `None` if a count has too many bits.
    fn add(&mut self, sum: &mut Sum, terms: Terms, times: i64, at: Place<'_>) -> Option<()> {
        for (id, by) in terms.into_iter().flatten() {
            let times = times.checked_mul(by)?;
            if let Some(number) = self.number(id, at) {
                sum.constant = sum.constant.checked_add(number.checked_mul(times)?)?;
                continue;
            }
            let count = sum.times.get(&id).copied().unwrap_or(0);
            match count.checked_add(times)? {
                0 => sum.times.remove(&id),
                count => sum.times.insert(id, count),
            };
        }
        Some(())
    }

    /// What an integer expression is the sum of, and `None` if it is none.
    fn terms(&mut self, id: ExprId, at: Place<'_>) -> Option<Terms> {
        let call = match design_kind(&self.word.exprs[id.index()].kind)? {
            DesignKind::Convert(a) | DesignKind::Qualify(a) => return Some([Some((*a, 1)), None]),
            DesignKind::Call(call) => call,
            _ => return None,
        };
        let operand = |i: usize| call.arguments.get(i).copied().flatten();
        let (a, b) = (operand(0)?, operand(1));
        let Callee::Operation(operation) = &call.callee else {
            return None;
        };
        Some(match (operation, b) {
            (Operation::Unary(UnaryOp::Minus), None) => [Some((a, -1)), None],
            (Operation::Binary(BinaryOp::Add), Some(b)) => [Some((a, 1)), Some((b, 1))],
            (Operation::Binary(BinaryOp::Sub), Some(b)) => [Some((a, 1)), Some((b, -1))],
            (Operation::Binary(BinaryOp::Mul), Some(b)) => match self.number(a, at) {
                Some(by) => [Some((b, by)), None],
                None => [Some((a, self.number(b, at)?)), None],
            },
            _ => return None,
        })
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
