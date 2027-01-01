//! A composite value with one part replaced, where the place of the part can depend on values.

use downto::design::{Bounds, ExprId, TypeId};
use downto::word::Step;
use sc_word::ValueId;
use std::rc::Rc;

use super::R;
use super::emit::Place;
use super::expr::{Node, Val};
use super::shape::{Entry, Shape};
use super::unit::Body;
use crate::vhdl::{Dim, integer_width};

/// A level between the whole value and the part: the value there and where the next one is in it.
struct Level {
    outer: Val,
    next: Next,
}

enum Next {
    /// From this bit up.
    Low(u32),
    /// The element at this place, counted from the lowest bits, of elements with this width.
    Element { place: ValueId, width: u32 },
}

impl Body<'_, '_> {
    /// `base` with `value` in the place of `part`, outermost first. An index outside an array is
    /// an error (IEEE 1076-2008 8.4), and the hardware then changes nothing.
    pub(super) fn update(
        &mut self,
        (base, part, value): (ExprId, &[Step], ExprId),
        ty: TypeId,
        at: Place<'_>,
    ) -> R<Val> {
        let (base, value) = (self.get(base)?, self.get(value)?);
        let mut levels = Vec::new();
        let mut inner = base.clone();
        for step in part {
            match step {
                Step::Index(indexes) => {
                    for index in indexes {
                        let index = self.get(*index)?;
                        inner = self.enter(inner, &index, &mut levels, at)?;
                    }
                }
                Step::Slice(Bounds::Static(range)) => {
                    self.firm(&inner, at)?;
                    let dim = Dim::of(range).or_else(|e| self.refuse(at, e))?;
                    let Some(next) = inner.shape.slice(dim) else {
                        return self.refuse(at, "slice outside the array");
                    };
                    inner = self.descend(inner, next, &mut levels, at)?;
                }
                Step::Slice(Bounds::Dynamic(_)) => {
                    return self
                        .refuse(at, "assignment to a slice with bounds that are not static");
                }
                Step::Field(field) => {
                    let Some(next) = inner.shape.field(*field) else {
                        return self.refuse(at, "element of a value that is no record");
                    };
                    inner = self.descend(inner, next, &mut levels, at)?;
                }
            }
        }
        let shape = self.typed(ty, base.shape.dim(), at)?;
        let is_open = matches!(self.types.get(ty.index()), Some(Entry::Open { .. }));
        let loose = is_open && base.loose;
        let value = self.fit_to(&value, &inner.shape, at)?;
        if inner.shape.width() == 0 {
            let base = self.fit_to(&base, &shape, at)?;
            return Ok(Val { loose, ..base });
        }
        let mut word = self.sized(&value, &inner.shape, at)?;
        for Level { outer, next } in levels.into_iter().rev() {
            let outer = self.sized(&outer, &outer.shape, at)?;
            word = match next {
                Next::Low(low) => self.ops.replace(outer, low, word, at)?,
                Next::Element { place, width } => {
                    self.ops.inject(outer, width, (place, word), at)?
                }
            };
        }
        let new = Val::new(Node::Word(word), base.shape);
        let new = self.fit_to(&new, &shape, at)?;
        Ok(Val { loose, ..new })
    }

    /// The part of `outer` from a bit up, with its level in `levels`.
    fn descend(
        &mut self,
        outer: Val,
        (low, shape): (u32, Rc<Shape>),
        levels: &mut Vec<Level>,
        at: Place<'_>,
    ) -> R<Val> {
        let inner = self.sub(&outer, low, shape, at)?;
        let next = Next::Low(low);
        levels.push(Level { outer, next });
        Ok(inner)
    }

    /// The element of `outer` at `index`, with its level in `levels`.
    fn enter(&mut self, outer: Val, index: &Val, levels: &mut Vec<Level>, at: Place<'_>) -> R<Val> {
        let (Some(dim), Some(element)) = (outer.shape.dim(), outer.shape.element()) else {
            return self.refuse(at, "index of a value that is no array");
        };
        self.firm(&outer, at)?;
        if let Node::Number(i) = index.node {
            let Some(next) = outer.shape.at(i) else {
                return self.refuse(at, format!("index {i} outside the array"));
            };
            return self.descend(outer, next, levels, at);
        }
        let width = element.width();
        if dim.len == 0 || width == 0 {
            return self.refuse(at, "index into an array without bits");
        }
        // With these bits every value of the index and every bound is another number, so the
        // distance of an index outside the array is that of no element.
        let (left, right) = (i64::from(dim.left), i64::from(dim.right));
        let (low, high) = (left.min(right), left.max(right));
        let is_signed = index.shape.is_signed() || low < 0;
        let low = if is_signed { low.min(-1) } else { low };
        let own = index.shape.width() + u32::from(is_signed && !index.shape.is_signed());
        let bits = own.max(integer_width(low, high).0);
        let place = self.distance(index, outer.shape.origin(dim), bits, at)?;
        let word = self.word_of(&outer, at)?;
        let one = self.ops.element(word, width, place, at)?;
        let inner = self.val(one, element);
        let next = Next::Element { place, width };
        levels.push(Level { outer, next });
        Ok(inner)
    }
}
