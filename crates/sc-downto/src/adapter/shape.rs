//! The exchange types of the VHDL types, and the values of constants as bits.

use downto::design::{
    ArrayValue, BaseType, Bounds, DesignUnit, Elements, IndexRange, Resolution, TypeId, TypeKind,
    Value,
};
use sc_frontend::exchange::model::{Field, Type};
use std::rc::Rc;

use super::Adapter;
use super::expr::MAX_WIDTH;
use crate::vhdl::{Class, Dim, base_name, integer_width, is_signed, static_range};

/// The bits of the literals of `std_ulogic` by position: `U X 0 1 Z W L H -`.
const LOGIC_BITS: [Bit; 9] = [
    Bit::X,
    Bit::X,
    Bit::Zero,
    Bit::One,
    Bit::Z,
    Bit::X,
    Bit::Zero,
    Bit::One,
    Bit::X,
];

/// How the exchange holds the values of a VHDL subtype.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    Scalar {
        class: Class,
        width: u32,
        signed: bool,
    },
    /// A one-dimensional array of single bits: one packed vector, the left element in the most
    /// significant bit.
    Vector { elem: Class, signed: bool, dim: Dim },
    /// Any other array, one level for each dimension. `ty` is the exchange type.
    Array { dim: Dim, elem: Rc<Shape>, ty: u32 },
    Record {
        fields: Rc<[(String, Shape)]>,
        ty: u32,
    },
}

impl Shape {
    pub(super) const BOOLEAN: Self = Self::Scalar {
        class: Class::Boolean,
        width: 1,
        signed: false,
    };

    /// The width of a packed shape.
    pub(super) fn width(&self) -> Option<u32> {
        match self {
            Self::Scalar { width, .. } => Some(*width),
            Self::Vector { dim, .. } => Some(dim.len),
            Self::Array { .. } | Self::Record { .. } => None,
        }
    }

    /// Whether the bits are signed and four-state.
    pub(super) fn flags(&self) -> (bool, bool) {
        match self {
            Self::Scalar { class, signed, .. } => (*signed, *class == Class::Logic),
            Self::Vector { elem, signed, .. } => (*signed, *elem == Class::Logic),
            Self::Array { .. } | Self::Record { .. } => (false, false),
        }
    }

    /// The integer shape of a value of `width` bits.
    pub(super) fn integer(width: u32, signed: bool) -> Self {
        Self::Scalar {
            class: Class::Integer,
            width,
            signed,
        }
    }
}

/// One bit of a constant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Bit {
    Zero,
    One,
    X,
    Z,
}

/// The low `width` bits of `v` in two's complement, the most significant first.
pub(super) fn integer_bits(v: i64, width: u32) -> Vec<Bit> {
    (0..width)
        .rev()
        .map(|i| {
            if (v >> i.min(63)) & 1 == 1 {
                Bit::One
            } else {
                Bit::Zero
            }
        })
        .collect()
}

/// The bits `b` as the hex text of the exchange, 1 where `on` holds.
pub(super) fn hex(bits: &[Bit], on: Bit) -> String {
    let mut text = String::with_capacity(bits.len() / 4 + 1);
    for nibble in bits.rchunks(4).rev() {
        let digit = nibble.iter().fold(0, |d, b| d * 2 + u32::from(*b == on));
        if (digit != 0 || !text.is_empty())
            && let Some(c) = char::from_digit(digit, 16)
        {
            text.push(c);
        }
    }
    if text.is_empty() {
        text.push('0');
    }
    text
}

/// The position numbers of a scalar value or of the elements of an array of scalars.
pub(super) fn positions(value: &Value) -> Option<Vec<i64>> {
    match value {
        Value::Integer(p) => Some(vec![*p]),
        Value::Array(a) => match &a.elements {
            Elements::Positions(p) => Some(p.iter().map(|&p| i64::from(p)).collect()),
            Elements::Integers(p) => Some(p.clone()),
            Elements::Values(v) => v
                .iter()
                .map(|v| match v {
                    Value::Integer(p) => Some(*p),
                    _ => None,
                })
                .collect(),
            Elements::Reals(_) => None,
        },
        _ => None,
    }
}

/// The value of the element or field at `position` of a composite value with one dimension.
pub(super) fn part(value: &Value, position: usize) -> Option<Value> {
    match value {
        Value::Record(fields) => fields.get(position).cloned(),
        Value::Array(ArrayValue { ranges, elements }) if ranges.len() == 1 => match elements {
            Elements::Positions(p) => p.get(position).map(|&p| Value::Integer(i64::from(p))),
            Elements::Integers(p) => p.get(position).map(|&p| Value::Integer(p)),
            Elements::Values(v) => v.get(position).cloned(),
            Elements::Reals(_) => None,
        },
        _ => None,
    }
}

/// The bits of a packed constant of `class`, the left element first.
pub(super) fn packed_bits(positions: &[i64], class: Class, width: u32) -> Option<Vec<Bit>> {
    match class {
        Class::Logic => positions
            .iter()
            .map(|&p| LOGIC_BITS.get(usize::try_from(p).ok()?).copied())
            .collect(),
        Class::Bit | Class::Boolean => Some(
            positions
                .iter()
                .map(|&p| if p == 0 { Bit::Zero } else { Bit::One })
                .collect(),
        ),
        Class::Enum | Class::Integer => match positions {
            [p] => Some(integer_bits(*p, width)),
            _ => None,
        },
    }
}

impl Adapter<'_> {
    /// The index of the type with these bits.
    pub(super) fn bits(
        &mut self,
        width: u32,
        (signed, four_state): (bool, bool),
        packed: Option<[i32; 2]>,
    ) -> u32 {
        let key = (width, signed, four_state, packed);
        if let Some(&id) = self.bit_types.get(&key) {
            return id;
        }
        let id = self.push_type(Type::Bits {
            width,
            signed,
            four_state,
            packed: packed.into_iter().collect(),
        });
        self.bit_types.insert(key, id);
        id
    }

    fn push_type(&mut self, ty: Type) -> u32 {
        self.ex.types.push(ty);
        super::index(self.ex.types.len() - 1)
    }

    /// The index of an array or struct type; equal types are one entry.
    fn composite(&mut self, ty: Type) -> u32 {
        let known = self
            .composites
            .iter()
            .copied()
            .find(|&id| self.ex.types.get(id as usize) == Some(&ty));
        known.unwrap_or_else(|| {
            let id = self.push_type(ty);
            self.composites.push(id);
            id
        })
    }

    /// The exchange type of a declaration of `shape`.
    pub(super) fn declared(&mut self, shape: &Shape) -> u32 {
        match shape {
            Shape::Scalar { width, .. } => self.bits(*width, shape.flags(), None),
            Shape::Vector { dim, .. } => {
                self.bits(dim.len, shape.flags(), Some([dim.left, dim.right]))
            }
            Shape::Array { ty, .. } | Shape::Record { ty, .. } => *ty,
        }
    }

    /// The shape of subtype `id` of unit `unit`. An open index range takes the bounds of
    /// `from`, the value that is converted to the subtype. The error says what has no shape.
    pub(super) fn shape(
        &mut self,
        unit: usize,
        id: TypeId,
        from: Option<&Shape>,
    ) -> Result<Shape, String> {
        let key = (unit, id);
        if let Some(shape) = self.shapes.get(&key) {
            return Ok(shape.clone());
        }
        let design = self.design;
        let du = &design.units[unit];
        let ty = &du.unit.types[id.index()];
        let shape = match &ty.kind {
            TypeKind::Enumeration { literals, range } => {
                self.enumeration(du, ty.base, literals.len(), range)?
            }
            TypeKind::Integer { range } => {
                let (low, high, _) = static_range(range)?;
                let (width, signed) = integer_width(low, high);
                Shape::integer(width, signed)
            }
            TypeKind::Array { indexes, element } => {
                let mut dims = Vec::with_capacity(indexes.len());
                for index in indexes {
                    if let TypeKind::Enumeration { .. } = du.unit.types[index.ty.index()].kind
                        && let Shape::Scalar {
                            class: Class::Logic,
                            ..
                        } = self.shape(unit, index.ty, None)?
                    {
                        return Err("array indexed by std_ulogic".to_owned());
                    }
                    dims.push(match (&index.range, from) {
                        (IndexRange::Static(range), _) => Dim::of(range)?,
                        (
                            IndexRange::Open,
                            Some(Shape::Vector { dim, .. } | Shape::Array { dim, .. }),
                        ) if indexes.len() == 1 => {
                            let shape = self.array(du, ty.base, vec![*dim], unit, *element)?;
                            return Ok(shape);
                        }
                        (IndexRange::Open, _) => {
                            return Err("array with an open index range".to_owned());
                        }
                        (IndexRange::Dynamic(_) | IndexRange::Unknown(_), _) => {
                            return Err("array with an index range that is not static".to_owned());
                        }
                    });
                }
                self.array(du, ty.base, dims, unit, *element)?
            }
            TypeKind::Record { fields } => {
                let mut shapes = Vec::with_capacity(fields.len());
                let mut list = Vec::with_capacity(fields.len());
                for field in fields {
                    let shape = self.shape(unit, field.ty, None)?;
                    if shape.width() == Some(0) {
                        return Err("record with a null array".to_owned());
                    }
                    list.push(Field {
                        name: field.name.to_string(),
                        ty: self.declared(&shape),
                        init: None,
                    });
                    shapes.push((field.name.to_string(), shape));
                }
                Shape::Record {
                    fields: shapes.into(),
                    ty: self.composite(Type::Struct { fields: list }),
                }
            }
            TypeKind::Physical { .. } => return Err("physical type".to_owned()),
            TypeKind::Floating { .. } => return Err("floating type".to_owned()),
            TypeKind::Access { .. } => return Err("access type".to_owned()),
            TypeKind::File { .. } => return Err("file type".to_owned()),
            TypeKind::Protected => return Err("protected type".to_owned()),
        };
        self.shapes.insert(key, shape.clone());
        Ok(shape)
    }

    fn enumeration(
        &mut self,
        du: &DesignUnit,
        base: BaseType,
        literals: usize,
        range: &Bounds,
    ) -> Result<Shape, String> {
        let name = base_name(du, base);
        let class = Class::of_enumeration(&name);
        if class != Class::Enum {
            return Ok(Shape::Scalar {
                class,
                width: 1,
                signed: false,
            });
        }
        let (low, high, _) = static_range(range)?;
        let (width, signed) = integer_width(low, high);
        self.note_encoding(du, base, &name, literals);
        Ok(Shape::Scalar {
            class,
            width,
            signed,
        })
    }

    /// An array of `elem` with the index range `dim`, which is not null.
    pub(super) fn array_of(&mut self, elem: Shape, dim: Dim) -> Shape {
        let ty = Type::Array {
            elem: self.declared(&elem),
            left: dim.left,
            right: dim.right,
        };
        Shape::Array {
            dim,
            elem: Rc::new(elem),
            ty: self.composite(ty),
        }
    }

    fn array(
        &mut self,
        du: &DesignUnit,
        base: BaseType,
        dims: Vec<Dim>,
        unit: usize,
        element: TypeId,
    ) -> Result<Shape, String> {
        let elem = self.shape(unit, element, None)?;
        if let (
            [dim],
            Shape::Scalar {
                class: class @ (Class::Logic | Class::Bit | Class::Boolean),
                ..
            },
        ) = (&*dims, &elem)
        {
            if dim.len > MAX_WIDTH {
                return Err(format!("vector wider than {MAX_WIDTH} bits"));
            }
            return Ok(Shape::Vector {
                elem: *class,
                signed: is_signed(&base_name(du, base)),
                dim: *dim,
            });
        }
        if elem.width() == Some(0) {
            return Err("array of null arrays".to_owned());
        }
        let mut shape = elem;
        for dim in dims.into_iter().rev() {
            if dim.len == 0 {
                return Err("null array of composite or multi-bit elements".to_owned());
            }
            shape = self.array_of(shape, dim);
        }
        Ok(shape)
    }
}

/// Whether the only resolution function of a signal is the one of `std_logic`.
pub(super) fn standard_resolution(du: &DesignUnit, resolution: &Resolution) -> bool {
    match resolution {
        Resolution::Unresolved => true,
        Resolution::Function(f) => du
            .unit
            .expanded_name(*f)
            .starts_with("ieee.std_logic_1164.resolved["),
        Resolution::Elements(e) => standard_resolution(du, e),
        Resolution::Fields(f) => f.iter().all(|r| standard_resolution(du, r)),
        Resolution::Unknown(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_has_no_leading_zeros_and_splits_the_masks() {
        use Bit::{One, X, Z, Zero};
        let bits = [Zero, Zero, One, X, Zero, One, Z, One, One];
        assert_eq!(hex(&bits, One), "4b");
        assert_eq!(hex(&bits, X), "20");
        assert_eq!(hex(&bits, Z), "4");
        assert_eq!(hex(&[Zero; 9], One), "0");
        assert_eq!(hex(&integer_bits(-1, 70), One), "3fffffffffffffffff");
    }
}
