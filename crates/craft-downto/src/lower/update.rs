//! A composite value with one part replaced, where the place of the part can depend on values.

use craft_word::ValueId;
use downto::design::{Bounds, DynamicRange, ExprId, TypeId};
use downto::word::Step;
use std::rc::Rc;

use super::R;
use super::emit::{Place, Put};
use super::expr::{Node, Val};
use super::free::Side;
use super::shape::Shape;
use super::slice::Window;
use super::unit::Body;
use crate::vhdl::Dim;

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
    /// The elements from this bit up, of elements with this width. The start is `turn` of them
    /// past a multiple of their number, if that is known.
    Elements {
        start: ValueId,
        width: u32,
        turn: Option<u32>,
    },
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

impl Body<'_, '_> {
    /// `base` with `value` in the place of `part`, outermost first. An index outside an array and
    /// a bound of a slice outside it are errors (IEEE 1076-2008 8.4, 8.5), and the hardware then
    /// changes nothing outside that array.
    pub(super) fn update(
        &mut self,
        (base, part, value): (ExprId, &[Step], ExprId),
        ty: TypeId,
        at: Place<'_>,
    ) -> R<Val> {
        let (base, value) = (self.copied_of(base, at)?, self.copied_of(value, at)?);
        let mut levels = Vec::new();
        let mut inner = base.clone();
        for (i, step) in part.iter().enumerate() {
            match step {
                Step::Index(indexes) => {
                    for index in indexes {
                        let index = self.get(*index)?;
                        inner = self.enter(inner, &index, &mut levels, at)?;
                    }
                }
                Step::Slice(Bounds::Static(range)) => {
                    let dim = Dim::of(range).or_else(|e| self.refuse(at, e))?;
                    inner = self.narrow(inner, dim, &mut levels, at)?;
                }
                // The elements of a slice have the index values that they have in its prefix, so the
                // step after it selects from the prefix.
                Step::Slice(Bounds::Dynamic(_)) if i + 1 < part.len() => {}
                Step::Slice(Bounds::Dynamic(range)) => {
                    let Some(len) = value.len() else {
                        return self.refuse(at, "value of a slice that is no array");
                    };
                    inner = self.overlay(inner, (range, len), &mut levels, at)?;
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
        let loose = base.loose && self.is_open(ty);
        let value = self.fit_to(&value, &inner.shape, at)?;
        if inner.shape.width() == 0 {
            let base = self.fit_to(&base, &shape, at)?;
            return Ok(Val { loose, ..base });
        }
        let mut word = self.sized(&value, &inner.shape, at)?;
        if let Some(unit) = &mut self.stores.unit {
            let widths = levels.iter().map(|level| match level.next {
                Next::Low(low) => low,
                Next::Element { width, .. } | Next::Elements { width, .. } => width,
            });
            *unit = widths.fold(gcd(*unit, inner.shape.width()), gcd);
        }
        let over = match base.node {
            Node::Word(v) if !self.ops.free_in(v).is_empty() => {
                let over = self.over(word, &levels, at)?;
                self.ops.sides([over, v]).map(|sides| (sides, [over, v]))
            }
            _ => None,
        };
        // Only a bit that the base has written and that this can write needs both.
        let is_in = |(sides, _): &(Vec<_>, _)| sides.iter().any(|(_, side)| *side == Side::Both);
        if over.as_ref().is_none_or(is_in) {
            for Level { outer, next } in levels.into_iter().rev() {
                let outer = self.sized(&outer, &outer.shape, at)?;
                word = match next {
                    Next::Low(low) => self.ops.replace(outer, low, word, at)?,
                    Next::Element { place, width } => {
                        self.ops.inject(outer, width, (place, word), at)?
                    }
                    Next::Elements { start, width, .. } => {
                        let put = Put {
                            base: outer,
                            start,
                            new: word,
                            elem: width,
                        };
                        self.ops.put(put, at)?
                    }
                };
            }
        }
        if let Some((sides, [over, under])) = over {
            word = self.ops.joined(&sides, [over, under, word], at)?;
        }
        let new = Val::new(Node::Word(word), base.shape);
        let new = self.fit_to(&new, &shape, at)?;
        Ok(Val { loose, ..new })
    }

    /// The value that a latch gets for a write of `word` to a part of it, if it keeps nothing else:
    /// each bit has that of `word` that it gets when it is written. A place that depends on values
    /// does not choose it, but for a slice whose start is not known to be so many elements past a
    /// multiple of its length. There the start opens the latch of a bit and chooses its data too.
    fn over(&mut self, mut word: ValueId, levels: &[Level], at: Place<'_>) -> R<ValueId> {
        for Level { outer, next } in levels.iter().rev() {
            let all = outer.shape.width();
            word = match *next {
                Next::Low(low) => self.ops.beside(word, low, all, at)?,
                Next::Element { .. } => self.ops.spread(word, all, at)?,
                Next::Elements { start, width, turn } => {
                    let turned = match turn {
                        Some(turn) => self.ops.turn(word, turn * width, at)?,
                        None => self.ops.turned(word, start, all, at)?,
                    };
                    self.ops.spread(turned, all, at)?
                }
            };
        }
        Ok(word)
    }

    /// The elements of `outer` with the index values `dim`, with their level in `levels`.
    fn narrow(&mut self, outer: Val, dim: Dim, levels: &mut Vec<Level>, at: Place<'_>) -> R<Val> {
        self.firm(&outer, at)?;
        match outer.shape.slice(dim) {
            Some(next) => self.descend(outer, next, levels, at),
            None => self.refuse(at, "slice outside the array"),
        }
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

    /// The slice `range` of `outer` with `len` elements, with its level in `levels`. Nothing reads
    /// what it had.
    fn overlay(
        &mut self,
        outer: Val,
        (range, len): (&DynamicRange, u32),
        levels: &mut Vec<Level>,
        at: Place<'_>,
    ) -> R<Val> {
        match self.window(&outer, range, len, at)? {
            Window::Static(range) => {
                let dim = Dim::of(&range).or_else(|e| self.refuse(at, e))?;
                self.narrow(outer, dim, levels, at)
            }
            Window::From(None, shape) => Ok(Val::new(Node::Null, shape)),
            Window::From(Some(start), shape) => {
                let inner = Val::new(Node::Null, shape);
                let width = outer.shape.element().map_or(1, |e| e.width());
                let turn = if self.ops.has_free() {
                    self.turn(&outer, range, len, at)?
                } else {
                    None
                };
                let next = Next::Elements { start, width, turn };
                levels.push(Level { outer, next });
                Ok(inner)
            }
        }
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
        let place = self.place_in(&outer.shape, dim, index, at)?;
        let word = self.word_of(&outer, at)?;
        let one = self.ops.element(word, width, place, at)?;
        let inner = self.val(one, element);
        let next = Next::Element { place, width };
        levels.push(Level { outer, next });
        Ok(inner)
    }
}
