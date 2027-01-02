//! The names and the storage of signals, in the forms of the Word IR.

use astli_sema::{Packed, Shape, Ty};
use craft_word::{NameStep, name_of_bits, packed_steps, quote_name};

/// A name of `astli` in the form of a Word IR name. `astli` writes an escaped identifier inside
/// a path as in the source, `\a.b ` with the space that ends it; here the characters of the name
/// syntax in it are quoted, and the rest of the path stays.
pub(super) fn path(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some((before, escaped)) = rest.split_once('\\') {
        out.push_str(before);
        let (identifier, after) = escaped
            .split_once(char::is_whitespace)
            .unwrap_or((escaped, ""));
        quote_name(identifier, &mut out);
        rest = after;
    }
    out.push_str(rest);
    out
}

/// The declared dimensions of a packed value, outermost first. The members of a packed struct
/// or union have none.
pub(super) fn dims(packed: &Packed) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    let mut shape = &packed.shape;
    loop {
        match shape {
            Shape::Vector { left, right } => {
                out.push((*left, *right));
                return out;
            }
            Shape::Array {
                left,
                right,
                element,
            } => {
                out.push((*left, *right));
                shape = &element.shape;
            }
            _ => return out,
        }
    }
}

/// Whether a value is declared with a range, as `logic [0:0]`, as against a scalar.
pub(super) fn ranged(ty: &Ty) -> bool {
    matches!(ty, Ty::Packed(p) if matches!(p.shape, Shape::Vector { .. } | Shape::Array { .. }))
}

/// Index `k` of an unpacked dimension, counted from its left bound, which is in the lowest bits.
fn index(left: i64, right: i64, k: u64) -> Option<i64> {
    let k = i64::try_from(k).ok()?;
    if right >= left {
        left.checked_add(k)
    } else {
        left.checked_sub(k)
    }
}

/// The steps of the declared name of the bit `p` of a type.
fn steps(mut ty: &Ty, mut p: u64) -> Option<Vec<NameStep>> {
    let mut out = Vec::new();
    loop {
        match ty {
            Ty::Packed(packed) => {
                packed_steps(&dims(packed), packed.width, p, &mut out)?;
                return Some(out);
            }
            Ty::Array(array) => {
                let each = array.element.bits()?;
                out.push(NameStep::Index(index(
                    array.left,
                    array.right,
                    p.checked_div(each)?,
                )?));
                p %= each;
                ty = &array.element;
            }
            Ty::Struct(s) if !s.union => {
                let mut found = None;
                for member in &s.members {
                    let width = member.ty.bits()?;
                    if p < width {
                        found = Some(member);
                        break;
                    }
                    p -= width;
                }
                let member = found?;
                out.push(NameStep::Field(member.name.to_string()));
                ty = &member.ty;
            }
            _ => return None,
        }
    }
}

/// The Word IR name of the register or latch that holds the bits `low..end` of the signal
/// `name`. `None` for a type without a layout.
pub(super) fn of_bits(name: &str, ty: &Ty, low: u64, end: u64) -> Option<String> {
    name_of_bits(&path(name), (low..end).rev().map(|p| steps(ty, p)))
}

/// A packed part of the storage of a signal, which is a port of its own in the Word IR.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Leaf {
    /// The text after the name of the signal: `[1]` for an element, `.f` for a member.
    pub(super) suffix: String,
    pub(super) low: u64,
    pub(super) width: u64,
}

/// The leaves of a type from the lowest bit up. `None` for a type without a layout.
pub(super) fn leaves(ty: &Ty) -> Option<Vec<Leaf>> {
    let mut out = Vec::new();
    // What is left to do, the next on top.
    let mut todo = vec![(ty, String::new())];
    let mut low = 0u64;
    while let Some((ty, suffix)) = todo.pop() {
        match ty {
            Ty::Packed(packed) => {
                let width = u64::from(packed.width);
                out.push(Leaf { suffix, low, width });
                low = low.checked_add(width)?;
            }
            Ty::Array(array) => {
                // The size first: a type wider than any word is not taken apart.
                if ty.bits()? > u64::from(craft_word::MAX_WIDTH) {
                    return None;
                }
                for k in (0..=array.left.abs_diff(array.right)).rev() {
                    let at = index(array.left, array.right, k)?;
                    todo.push((&array.element, format!("{suffix}[{at}]")));
                }
            }
            Ty::Struct(s) if !s.union => {
                for member in s.members.iter().rev() {
                    let mut suffix = format!("{suffix}.");
                    quote_name(&member.name, &mut suffix);
                    todo.push((&member.ty, suffix));
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_escaped_identifier_is_quoted_and_the_path_around_it_is_not() {
        assert_eq!(path("g[0].q"), "g[0].q");
        assert_eq!(path("\\a.b[1] .q"), "a\\.b\\[1\\].q");
        assert_eq!(path("u.\\x,y "), "u.x\\,y");
        assert_eq!(path("\\x\\y "), "x\\\\y");
    }
}
