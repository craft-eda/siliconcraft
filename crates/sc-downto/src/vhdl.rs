//! Facts of VHDL that do not depend on the form that the design is mapped to: the values of the
//! logic type, the classes and index ranges of types, and the operators by name.

use downto::design::{
    BaseType, Bounds, DesignUnit, Elements, Range, Region, RegionId, RegionKind, TypeId, TypeKind,
    Unit, Value,
};
use std::collections::BTreeMap;

/// The position numbers of `std_ulogic` that have the value 0 or 1 of a driven bit.
pub(crate) const LOGIC_ZERO: u8 = 2;
/// See [`LOGIC_ZERO`].
pub(crate) const LOGIC_ONE: u8 = 3;
/// The position numbers of the weak values `'L'` and `'H'`.
pub(crate) const LOGIC_WEAK: [u8; 2] = [6, 7];
/// The position number of `'U'`.
pub(crate) const LOGIC_UNSET: u8 = 0;
/// The position number of `'X'`.
pub(crate) const LOGIC_UNKNOWN: u8 = 1;
/// The position number of `'Z'`.
pub(crate) const LOGIC_OFF: u8 = 4;
/// The position number of the don't-care value `'-'`.
pub(crate) const LOGIC_ANY: u8 = 8;

/// The class of a scalar type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    /// `std_ulogic` and its subtypes, one four-state bit.
    Logic,
    /// `bit`, one two-state bit.
    Bit,
    /// `boolean`, one two-state bit.
    Boolean,
    /// Any other enumeration, by position number.
    Enum,
    /// An integer type.
    Integer,
}

/// The bounds and the number of elements of one array dimension; the bounds of an enumeration
/// index are position numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Dim {
    pub(crate) left: i32,
    pub(crate) right: i32,
    pub(crate) len: u32,
}

impl Dim {
    /// `len - 1 downto 0`, for a value whose bounds nothing reads.
    pub(crate) fn down(len: u32) -> Self {
        Self {
            left: i32::try_from(len).unwrap_or(i32::MAX).saturating_sub(1),
            right: 0,
            len,
        }
    }

    /// `1 to len`.
    pub(crate) fn up(len: u32) -> Self {
        Self {
            left: 1,
            right: i32::try_from(len).unwrap_or(i32::MAX),
            len,
        }
    }

    pub(crate) fn of(range: &Range) -> Result<Self, String> {
        use downto::design::Direction::{Downto, To};
        let bound = |b| i32::try_from(b).map_err(|_| format!("index bound {b} above 32 bits"));
        let len = match range.direction {
            To => i128::from(range.right) - i128::from(range.left) + 1,
            Downto => i128::from(range.left) - i128::from(range.right) + 1,
        };
        Ok(Self {
            left: bound(range.left)?,
            right: bound(range.right)?,
            len: u32::try_from(len.max(0)).map_err(|_| "array above 32 bits".to_owned())?,
        })
    }

    /// The index at a distance from the left bound.
    pub(crate) fn index(&self, position: u32) -> i64 {
        let (left, position) = (i64::from(self.left), i64::from(position));
        if self.left <= self.right {
            left + position
        } else {
            left - position
        }
    }

    /// The distance of index `i` from the left bound.
    pub(crate) fn position(&self, i: i64) -> Option<u32> {
        let (l, r) = (i64::from(self.left), i64::from(self.right));
        let ok = self.len > 0 && i >= l.min(r) && i <= l.max(r);
        ok.then(|| u32::try_from(i.abs_diff(l)).ok()).flatten()
    }
}

impl Class {
    /// The class of the enumeration type with the expanded name `name`.
    pub(crate) fn of_enumeration(name: &str) -> Self {
        match name {
            "ieee.std_logic_1164.std_ulogic" => Self::Logic,
            "std.standard.bit" => Self::Bit,
            "std.standard.boolean" => Self::Boolean,
            _ => Self::Enum,
        }
    }
}

/// Whether the array type with the expanded name `name` holds numbers with a sign.
pub(crate) fn is_signed(name: &str) -> bool {
    matches!(
        name,
        "ieee.numeric_std.unresolved_signed" | "ieee.numeric_bit.signed"
    )
}

/// The least width that holds every integer of `min..=max`, and whether it is signed: unsigned
/// when no value is negative.
pub(crate) fn integer_width(min: i64, max: i64) -> (u32, bool) {
    let magnitude = |v: i64| 64 - if v < 0 { !v } else { v }.leading_zeros();
    if min >= 0 {
        (magnitude(max).max(1), false)
    } else {
        (magnitude(min).max(magnitude(max)) + 1, true)
    }
}

/// The least, the greatest and the left value of the range of a scalar type.
pub(crate) fn static_range(range: &Bounds) -> Result<(i64, i64, i64), String> {
    match range {
        Bounds::Static(r) => Ok((r.left.min(r.right), r.left.max(r.right), r.left)),
        Bounds::Dynamic(_) => Err("scalar type with a range that is not static".to_owned()),
    }
}

pub(crate) fn base_name(du: &DesignUnit, base: BaseType) -> String {
    match base {
        BaseType::Declared(d) => du.unit.expanded_name(d),
        BaseType::UniversalInteger => "universal integer".to_owned(),
        BaseType::UniversalReal => "universal real".to_owned(),
    }
}

/// The position numbers of a scalar value or of the elements of an array of scalars.
pub(crate) fn positions(value: &Value) -> Option<Vec<i64>> {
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

/// The literal of an integer, an enumeration or a string that has the value `value` of the type
/// `ty`; `None` for a value of another type.
pub(crate) fn literal(unit: &Unit, value: &Value, ty: TypeId) -> Option<String> {
    let of_enumeration = |ty: TypeId, p: i64| match &unit.types.get(ty.index())?.kind {
        TypeKind::Enumeration { literals, .. } => literals.get(usize::try_from(p).ok()?),
        _ => None,
    };
    match (value, &unit.types.get(ty.index())?.kind) {
        (Value::Integer(p), TypeKind::Integer { .. }) => Some(p.to_string()),
        (Value::Integer(p), TypeKind::Enumeration { .. }) => {
            of_enumeration(ty, *p).map(ToString::to_string)
        }
        (Value::Array(_), TypeKind::Array { element, .. }) => {
            let character = |p: &i64| {
                let name = of_enumeration(*element, *p)?.as_str();
                name.strip_prefix('\'')?.strip_suffix('\'')
            };
            let text: Option<String> = positions(value)?.iter().map(character).collect();
            text.map(|t| format!("\"{t}\""))
        }
        _ => None,
    }
}

/// How many blocks of the same `for` generate statement are before each region.
pub(crate) fn ordinals(regions: &[Region]) -> Vec<usize> {
    let mut seen = BTreeMap::new();
    regions
        .iter()
        .map(|r| {
            if !matches!(r.kind, RegionKind::ForGenerate { .. }) {
                return 0;
            }
            let count = seen
                .entry((
                    r.parent.map(RegionId::index),
                    r.label.as_ref().map(ToString::to_string),
                ))
                .or_insert(0);
            *count += 1;
            *count - 1
        })
        .collect()
}

/// The names of the blocks around a declaration of `region`, each followed by `$`; a block of a
/// `for` generate statement with its place in `ordinals`.
pub(crate) fn prefix(regions: &[Region], ordinals: &[usize], region: RegionId) -> String {
    let mut names = Vec::new();
    let mut at = Some(region);
    while let Some(id) = at {
        let r = &regions[id.index()];
        if let Some(label) = &r.label {
            names.push(match r.kind {
                RegionKind::ForGenerate { .. } => format!("{label}_{}$", ordinals[id.index()]),
                _ => format!("{label}$"),
            });
        }
        at = r.parent;
    }
    names.into_iter().rev().collect()
}

/// An ordinary relation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Relation {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// A shift or rotation. A negative number of places shifts the other way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shift {
    Left,
    Right,
    /// To the left; the other way it is [`Shift::RightSigned`].
    LeftSigned,
    /// To the right with copies of the sign bit; the other way it is [`Shift::Left`].
    RightSigned,
    RotateLeft,
    RotateRight,
}

impl Shift {
    pub(crate) fn reversed(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right | Self::RightSigned => Self::Left,
            Self::LeftSigned => Self::RightSigned,
            Self::RotateLeft => Self::RotateRight,
            Self::RotateRight => Self::RotateLeft,
        }
    }
}

/// The operators that divide.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Quotient {
    Div,
    Rem,
    Mod,
}

/// The relation of an operator symbol, and whether it is a matching one.
pub(crate) fn relation(name: &str) -> Option<(Relation, bool)> {
    let symbol = name.strip_prefix('"')?.strip_suffix('"')?;
    let (matching, symbol) = symbol
        .strip_prefix('?')
        .map_or((false, symbol), |s| (true, s));
    let relation = match symbol {
        "=" => Relation::Eq,
        "/=" => Relation::Ne,
        "<" => Relation::Lt,
        "<=" => Relation::Le,
        ">" => Relation::Gt,
        ">=" => Relation::Ge,
        _ => return None,
    };
    Some((relation, matching))
}

/// Which package an operation of `numeric_std` or `numeric_bit` is of. `numeric_bit` has the
/// same operations on `bit`; only the differences ask for it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Numeric {
    Std,
    Bit,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_integer_range_takes_the_least_width_that_holds_it() {
        for ((min, max), want) in [
            ((0, 0), (1, false)),
            ((0, 7), (3, false)),
            ((0, 8), (4, false)),
            ((0, i64::from(i32::MAX)), (31, false)),
            ((i64::from(i32::MIN), i64::from(i32::MAX)), (32, true)),
            ((-4, 3), (3, true)),
            ((-5, 3), (4, true)),
            ((-1, 8), (5, true)),
        ] {
            assert_eq!(integer_width(min, max), want, "{min} to {max}");
        }
    }
}
