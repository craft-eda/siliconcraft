//! The bits of VHDL types and of their values.
//!
//! Every value is one flat word. An array of single bits has its left element in the most
//! significant bit. Any other array has the element at its left bound in the lowest bits, and a
//! record has its first element there, as in the Word IR of the exchange.

use downto::design::{
    ArrayValue, BaseType, Bounds, DesignUnit, Direction, Elements, IndexRange, Selector, Type,
    TypeId, TypeKind, Value,
};
use downto::word::WordUnit;
use sc_word::MAX_WIDTH;
use std::rc::Rc;

use crate::vhdl::{
    Class, Dim, LOGIC_ONE, LOGIC_ZERO, base_name, integer_width, is_signed, static_range,
};

/// How a value of a VHDL subtype is held.
#[derive(Clone, Debug)]
pub(super) enum Shape {
    Scalar(Scalar),
    /// A one-dimensional array of single bits. `signed` says that it is a number with a sign.
    Vector {
        elem: Class,
        signed: bool,
        dim: Dim,
    },
    /// Any other array, one level for each dimension.
    Array {
        dim: Dim,
        elem: Rc<Shape>,
        width: u32,
    },
    Record {
        fields: Rc<[Field]>,
        width: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Scalar {
    pub(super) class: Class,
    pub(super) width: u32,
    pub(super) signed: bool,
    /// The value or position number at the left bound, the default initial value.
    pub(super) left: i64,
}

#[derive(Clone, Debug)]
pub(super) struct Field {
    pub(super) name: String,
    pub(super) shape: Rc<Shape>,
    /// The lowest bit in the record.
    pub(super) low: u32,
}

impl Shape {
    pub(super) fn bit(class: Class) -> Self {
        Self::Scalar(Scalar {
            class,
            width: 1,
            signed: false,
            left: 0,
        })
    }

    pub(super) fn integer(width: u32, signed: bool) -> Self {
        Self::Scalar(Scalar {
            class: Class::Integer,
            width,
            signed,
            left: 0,
        })
    }

    pub(super) fn width(&self) -> u32 {
        match self {
            Self::Scalar(s) => s.width,
            Self::Vector { dim, .. } => dim.len,
            Self::Array { width, .. } | Self::Record { width, .. } => *width,
        }
    }

    pub(super) fn is_signed(&self) -> bool {
        match self {
            Self::Scalar(s) => s.signed,
            Self::Vector { signed, .. } => *signed,
            Self::Array { .. } | Self::Record { .. } => false,
        }
    }

    /// The index range of an array.
    pub(super) fn dim(&self) -> Option<Dim> {
        match self {
            Self::Vector { dim, .. } | Self::Array { dim, .. } => Some(*dim),
            Self::Scalar(_) | Self::Record { .. } => None,
        }
    }

    /// The same array with the index range `new` of the same length.
    pub(super) fn ranged(&self, new: Dim) -> Self {
        let mut shape = self.clone();
        if let Self::Vector { dim, .. } | Self::Array { dim, .. } = &mut shape {
            *dim = new;
        }
        shape
    }

    /// A vector of `width` elements of the same type, with the range `width - 1 downto 0`.
    pub(super) fn resized(&self, width: u32) -> Self {
        match self {
            Self::Vector { elem, signed, .. } => Self::Vector {
                elem: *elem,
                signed: *signed,
                dim: Dim::down(width),
            },
            other => other.clone(),
        }
    }

    /// The shape of an element of an array, and its width.
    pub(super) fn element(&self) -> Option<Rc<Self>> {
        match self {
            Self::Vector { elem, .. } => Some(Rc::new(Self::bit(*elem))),
            Self::Array { elem, .. } => Some(Rc::clone(elem)),
            Self::Scalar(_) | Self::Record { .. } => None,
        }
    }

    /// The index of the element in the lowest bits of an array with the range `dim`, and whether
    /// the indexes go up from there.
    pub(super) fn origin(&self, dim: Dim) -> (i64, bool) {
        let (left, right) = (i64::from(dim.left), i64::from(dim.right));
        match self {
            Self::Vector { .. } => (right, left > right),
            _ => (left, left < right),
        }
    }

    /// The lowest bit and the shape of the element at `index`.
    pub(super) fn at(&self, index: i64) -> Option<(u32, Rc<Self>)> {
        let place = self.dim()?.position(index)?;
        let element = self.element()?;
        let low = match self {
            Self::Vector { dim, .. } => dim.len - 1 - place,
            _ => place * element.width(),
        };
        Some((low, element))
    }

    /// The lowest bit and the shape of the elements from `dim.left` to `dim.right`; none when the
    /// slice is not in the array. A null slice is in every array.
    pub(super) fn slice(&self, dim: Dim) -> Option<(u32, Rc<Self>)> {
        let own = self.dim()?;
        let low = if dim.len == 0 {
            0
        } else {
            let left = own.position(dim.left.into())?;
            let right = own.position(dim.right.into())?;
            if left > right {
                return None;
            }
            match self {
                Self::Vector { .. } => own.len - 1 - right,
                _ => left * self.element()?.width(),
            }
        };
        let shape = match self {
            Self::Array { elem, .. } => Self::Array {
                dim,
                elem: Rc::clone(elem),
                width: dim.len * elem.width(),
            },
            other => other.ranged(dim),
        };
        Some((low, Rc::new(shape)))
    }

    pub(super) fn field(&self, field: u32) -> Option<(u32, Rc<Self>)> {
        let Self::Record { fields, .. } = self else {
            return None;
        };
        let field = fields.get(field as usize)?;
        Some((field.low, Rc::clone(&field.shape)))
    }

    /// The lowest bit and the shape of the part that static selectors name.
    pub(super) fn part(self: &Rc<Self>, steps: &[Selector]) -> Option<(u32, Rc<Self>)> {
        let (mut low, mut shape) = (0, Rc::clone(self));
        for step in steps {
            let count = match step {
                Selector::Index(indexes) => indexes.len(),
                Selector::Slice(_) | Selector::Field(_) => 1,
            };
            for i in 0..count {
                let (at, inner) = match step {
                    Selector::Index(indexes) => shape.at(indexes[i]),
                    Selector::Slice(range) => shape.slice(Dim::of(range).ok()?),
                    Selector::Field(field) => shape.field(*field),
                }?;
                (low, shape) = (low + at, inner);
            }
        }
        Some((low, shape))
    }

    /// Whether the bits of the two mean the same, whatever the index ranges are.
    pub(super) fn is_same(self: &Rc<Self>, other: &Rc<Self>) -> bool {
        let mut todo = vec![(Rc::clone(self), Rc::clone(other))];
        while let Some((a, b)) = todo.pop() {
            if Rc::ptr_eq(&a, &b) {
                continue;
            }
            match (&*a, &*b) {
                (Self::Scalar(x), Self::Scalar(y))
                    if (x.class, x.width, x.signed) == (y.class, y.width, y.signed) => {}
                (Self::Vector { dim, .. }, Self::Vector { dim: of, .. }) if dim.len == of.len => {}
                (
                    Self::Array { dim, elem, .. },
                    Self::Array {
                        dim: of,
                        elem: other,
                        ..
                    },
                ) if dim.len == of.len => todo.push((Rc::clone(elem), Rc::clone(other))),
                (Self::Record { fields, .. }, Self::Record { fields: others, .. })
                    if fields.len() == others.len() =>
                {
                    let pairs = fields.iter().zip(others.iter());
                    todo.extend(pairs.map(|(x, y)| (Rc::clone(&x.shape), Rc::clone(&y.shape))));
                }
                _ => return false,
            }
        }
        true
    }

    /// The elements of `value` as position numbers of `std_ulogic`, the lowest bit first. The bits
    /// of any other type are `'0'` and `'1'`.
    pub(super) fn cells(&self, value: &Value) -> Result<Vec<u8>, &'static str> {
        const LENGTH: &str = "constant whose length differs from that of its type";
        let mut out = Vec::with_capacity(self.width() as usize);
        // What is left, the lowest bits on top.
        let mut todo: Vec<(&Self, Part<'_>)> = vec![(self, Part::Whole(value))];
        while let Some((shape, value)) = todo.pop() {
            match (shape, value) {
                (Self::Scalar(s), value) => {
                    let Some(p) = value.position() else {
                        return Err("constant of a type without bits");
                    };
                    s.push_cells(p, &mut out);
                }
                (Self::Vector { elem, dim, .. }, Part::Whole(Value::Array(a))) => {
                    let scalar = Scalar {
                        class: *elem,
                        width: 1,
                        signed: false,
                        left: 0,
                    };
                    let elements = elements(a, dim.len).ok_or(LENGTH)?;
                    for element in elements.rev() {
                        let p = element.position().ok_or(LENGTH)?;
                        scalar.push_cells(p, &mut out);
                    }
                }
                (Self::Array { dim, elem, .. }, Part::Whole(Value::Array(a))) => {
                    // One level of the shape is one dimension of the value.
                    if a.ranges.len() > 1 {
                        let (shape, count) = innermost(shape, a.ranges.len()).ok_or(LENGTH)?;
                        let all = elements(a, count).ok_or(LENGTH)?;
                        todo.extend(all.rev().map(|v| (shape, v)));
                    } else {
                        let all = elements(a, dim.len).ok_or(LENGTH)?;
                        todo.extend(all.rev().map(|v| (&**elem, v)));
                    }
                }
                (Self::Record { fields, .. }, Part::Whole(Value::Record(values)))
                    if fields.len() == values.len() =>
                {
                    let all = fields.iter().zip(values).rev();
                    todo.extend(all.map(|(f, v)| (&*f.shape, Part::Whole(v))));
                }
                _ => return Err(LENGTH),
            }
        }
        if out.len() == self.width() as usize {
            Ok(out)
        } else {
            Err(LENGTH)
        }
    }

    /// The default initial value: the left bound of each scalar type (IEEE 1076-2008 6.4.2.3).
    pub(super) fn default_cells(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.width() as usize);
        let mut todo = vec![self];
        while let Some(shape) = todo.pop() {
            match shape {
                Self::Scalar(s) => s.push_cells(s.left, &mut out),
                Self::Vector { elem, dim, .. } => {
                    let cell = if *elem == Class::Logic { 0 } else { LOGIC_ZERO };
                    out.extend(std::iter::repeat_n(cell, dim.len as usize));
                }
                Self::Array { dim, elem, .. } => {
                    todo.extend(std::iter::repeat_n(&**elem, dim.len as usize));
                }
                Self::Record { fields, .. } => {
                    todo.extend(fields.iter().rev().map(|f| &*f.shape));
                }
            }
        }
        out
    }

    /// The packed parts that are ports of their own, from the lowest bit up. A null array has
    /// none.
    pub(super) fn leaves(&self) -> Vec<Leaf> {
        let mut out = Vec::new();
        let mut low = 0;
        let mut todo = vec![(self, String::new())];
        while let Some((shape, suffix)) = todo.pop() {
            match shape {
                _ if shape.width() == 0 => {}
                Self::Scalar(_) | Self::Vector { .. } => {
                    let width = shape.width();
                    let is_vector = suffix.is_empty() && matches!(shape, Self::Vector { .. });
                    out.push(Leaf {
                        suffix,
                        low,
                        width,
                        is_vector,
                    });
                    low += width;
                }
                Self::Array { dim, elem, .. } => {
                    let (left, up) = (i64::from(dim.left), dim.left <= dim.right);
                    for k in (0..i64::from(dim.len)).rev() {
                        let at = if up { left + k } else { left - k };
                        todo.push((&**elem, format!("{suffix}[{at}]")));
                    }
                }
                Self::Record { fields, .. } => {
                    for field in fields.iter().rev() {
                        todo.push((&*field.shape, format!("{suffix}.{}", field.name)));
                    }
                }
            }
        }
        out
    }
}

/// A packed part of a signal, which is a port of its own in the Word IR.
pub(super) struct Leaf {
    /// The text after the name of the signal: `[1]` for an element, `.f` for a record element.
    pub(super) suffix: String,
    pub(super) low: u32,
    pub(super) width: u32,
    /// Whether the signal itself is an array of bits, also of one.
    pub(super) is_vector: bool,
}

impl Scalar {
    fn push_cells(self, position: i64, out: &mut Vec<u8>) {
        if self.class == Class::Logic {
            out.push(u8::try_from(position).unwrap_or(0));
        } else {
            let bit = |i: u32| (position >> i.min(63)) & 1 == 1;
            out.extend((0..self.width).map(|i| if bit(i) { LOGIC_ONE } else { LOGIC_ZERO }));
        }
    }
}

/// A value or an element of a packed array value.
#[derive(Clone, Copy)]
enum Part<'a> {
    Whole(&'a Value),
    Position(i64),
}

impl Part<'_> {
    fn position(self) -> Option<i64> {
        match self {
            Self::Position(p) | Self::Whole(&Value::Integer(p)) => Some(p),
            Self::Whole(_) => None,
        }
    }
}

/// The elements of an array value in order, when it has `count`.
fn elements(
    value: &ArrayValue,
    count: u32,
) -> Option<impl DoubleEndedIterator<Item = Part<'_>> + use<'_>> {
    let len = match &value.elements {
        Elements::Positions(p) => p.len(),
        Elements::Integers(p) => p.len(),
        Elements::Values(v) => v.len(),
        Elements::Reals(_) => return None,
    };
    let at = move |i: usize| match &value.elements {
        Elements::Positions(p) => Part::Position(i64::from(p[i])),
        Elements::Integers(p) => Part::Position(p[i]),
        Elements::Values(v) => Part::Whole(&v[i]),
        Elements::Reals(_) => Part::Position(0),
    };
    (len == count as usize).then(|| (0..len).map(at))
}

/// The shape below `levels` array levels of `shape`, and how many of them there are.
fn innermost(mut shape: &Shape, levels: usize) -> Option<(&Shape, u32)> {
    let mut count = 1u32;
    for _ in 0..levels {
        match shape {
            Shape::Array { dim, elem, .. } => {
                count = count.checked_mul(dim.len)?;
                shape = elem;
            }
            _ => return None,
        }
    }
    Some((shape, count))
}

/// What the table of a unit says of a type.
#[derive(Clone, Debug)]
pub(super) enum Entry {
    Known(Rc<Shape>),
    /// An array of one dimension whose index range its values have.
    Open {
        elem: Rc<Shape>,
        signed: bool,
        /// The left bound of the index subtype, and whether that subtype is descending.
        first: (i64, bool),
    },
    /// Why it has no shape.
    Bad(String),
}

impl Entry {
    /// Whether the values are packed bits, the left one the most significant.
    pub(super) fn is_vector(&self) -> bool {
        let of = |shape: &Shape| matches!(shape, Shape::Vector { .. });
        match self {
            Self::Known(shape) => of(shape),
            Self::Open { elem, signed, .. } => {
                array(elem, *signed, Dim::down(1)).is_ok_and(|shape| of(&shape))
            }
            Self::Bad(_) => false,
        }
    }
}

/// The shapes of the types of a unit, by [`TypeId`]. A type stands after those it is made of.
pub(super) fn table(du: &DesignUnit, word: &WordUnit) -> Vec<Entry> {
    let count = du.unit.types.len() + word.types.len();
    let mut out: Vec<Entry> = Vec::with_capacity(count);
    for ty in du.unit.types.iter().chain(&word.types) {
        let entry = entry(du, word, ty, &out).unwrap_or_else(Entry::Bad);
        out.push(entry);
    }
    out
}

fn known(table: &[Entry], id: TypeId) -> Result<&Rc<Shape>, String> {
    match table.get(id.index()) {
        Some(Entry::Known(shape)) => Ok(shape),
        Some(Entry::Open { .. }) => Err("array with an open index range".to_owned()),
        Some(Entry::Bad(why)) => Err(why.clone()),
        None => Err("type without a place in its table".to_owned()),
    }
}

fn entry(du: &DesignUnit, word: &WordUnit, ty: &Type, table: &[Entry]) -> Result<Entry, String> {
    let of = |id| word.ty(du, id);
    let scalar = |class, low: i64, high, left| {
        let (width, signed) = match class {
            Class::Enum | Class::Integer => integer_width(low, high),
            Class::Logic | Class::Bit | Class::Boolean => (1, false),
        };
        Entry::Known(Rc::new(Shape::Scalar(Scalar {
            class,
            width,
            signed,
            left,
        })))
    };
    Ok(match &ty.kind {
        TypeKind::Enumeration { range, .. } => {
            let (low, high, left) = static_range(range)?;
            scalar(
                Class::of_enumeration(&base_name(du, ty.base)),
                low,
                high,
                left,
            )
        }
        TypeKind::Integer { range } => {
            let (low, high, left) = static_range(range)?;
            scalar(Class::Integer, low, high, left)
        }
        TypeKind::Array { indexes, element } => {
            let elem = Rc::clone(known(table, *element)?);
            let mut dims = Vec::with_capacity(indexes.len());
            for index in indexes {
                if matches!(known(table, index.ty).map(|s| &**s),
                    Ok(Shape::Scalar(s)) if s.class == Class::Logic)
                {
                    return Err("array indexed by std_ulogic".to_owned());
                }
                match &index.range {
                    IndexRange::Static(range) => dims.push(Dim::of(range)?),
                    IndexRange::Open if indexes.len() == 1 => {
                        let signed = is_signed(&base_name(du, ty.base));
                        let first = first(&of(index.ty).kind)?;
                        return Ok(Entry::Open {
                            elem,
                            signed,
                            first,
                        });
                    }
                    IndexRange::Open => return Err("array with an open index range".to_owned()),
                    IndexRange::Dynamic(_) | IndexRange::Unknown(_) => {
                        return Err("array with an index range that is not static".to_owned());
                    }
                }
            }
            if let [dim] = *dims {
                let signed = is_signed(&base_name(du, ty.base));
                return array(&elem, signed, dim).map(Entry::Known);
            }
            let mut shape = elem;
            for dim in dims.into_iter().rev() {
                shape = level(shape, dim)?;
            }
            Entry::Known(shape)
        }
        TypeKind::Record { fields } => {
            let mut list = Vec::with_capacity(fields.len());
            let mut width = 0;
            for field in fields {
                let shape = Rc::clone(known(table, field.ty)?);
                let low = width;
                width = wide(u64::from(low) + u64::from(shape.width()))?;
                list.push(Field {
                    name: field.name.to_string(),
                    shape,
                    low,
                });
            }
            Entry::Known(Rc::new(Shape::Record {
                fields: list.into(),
                width,
            }))
        }
        TypeKind::Physical { .. } => return Err("physical type".to_owned()),
        TypeKind::Floating { .. } => return Err("floating type".to_owned()),
        TypeKind::Access { .. } => return Err("access type".to_owned()),
        TypeKind::File { .. } => return Err("file type".to_owned()),
        TypeKind::Protected => return Err("protected type".to_owned()),
    })
}

/// The left bound of an index subtype, and whether it is descending.
fn first(kind: &TypeKind) -> Result<(i64, bool), String> {
    match kind {
        TypeKind::Enumeration {
            range: Bounds::Static(range),
            ..
        }
        | TypeKind::Integer {
            range: Bounds::Static(range),
        } => Ok((range.left, range.direction == Direction::Downto)),
        _ => Err("array with an index type whose range is not static".to_owned()),
    }
}

fn wide(width: u64) -> Result<u32, String> {
    u32::try_from(width)
        .ok()
        .filter(|w| *w <= MAX_WIDTH)
        .ok_or_else(|| format!("value wider than {MAX_WIDTH} bits"))
}

fn level(elem: Rc<Shape>, dim: Dim) -> Result<Rc<Shape>, String> {
    let width = wide(u64::from(dim.len) * u64::from(elem.width()))?;
    Ok(Rc::new(Shape::Array { dim, elem, width }))
}

/// An array of one dimension of `elem`.
pub(super) fn array(elem: &Rc<Shape>, signed: bool, dim: Dim) -> Result<Rc<Shape>, String> {
    if let Shape::Scalar(Scalar {
        class: class @ (Class::Logic | Class::Bit | Class::Boolean),
        ..
    }) = &**elem
    {
        wide(dim.len.into())?;
        return Ok(Rc::new(Shape::Vector {
            elem: *class,
            signed,
            dim,
        }));
    }
    level(Rc::clone(elem), dim)
}

/// The name and the number of literals of each enumeration of the unit that the user declares,
/// with the place of its declaration.
pub(super) fn enumerations(
    du: &DesignUnit,
) -> impl Iterator<Item = (String, usize, downto::design::SpanId)> + '_ {
    du.unit.types.iter().filter_map(|ty| {
        let (TypeKind::Enumeration { literals, .. }, BaseType::Declared(d)) = (&ty.kind, ty.base)
        else {
            return None;
        };
        let name = base_name(du, ty.base);
        let is_user = Class::of_enumeration(&name) == Class::Enum && !name.starts_with("std.");
        let span = du.unit.declarations[d.index()].span;
        is_user.then_some((name, literals.len(), span))
    })
}
