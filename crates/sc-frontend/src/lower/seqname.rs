//! The names of the bits of a sequential element.
//!
//! A register, latch or clock gate holds bits `a..b` of a variable. Its Word IR name lists the
//! declared name of each bit, as a reader of the RTL writes it: `q[5]` for bit 1 of the part
//! `q[7:4]`, whatever the direction and the bounds of the declaration, `mem[3][5]` for bit 5
//! of element 3 of an unpacked array of vectors, `s.f[2]` for a bit of a struct member. The
//! form is that of `sc_word::bit_names`.

use std::fmt::Write as _;

use sc_word::MAX_WIDTH;

use super::name::Layouts;
use crate::exchange::model::{Exchange, Type};

/// One step of the declared name of a bit.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Step {
    Index(i64),
    Field(String),
}

/// A selector of a piece: one index, or a run from the most significant bit down.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Sel {
    Index(i64),
    Range(i64, i64),
}

/// A part of the name: the steps up to the last field, then selectors.
#[derive(Clone, Debug)]
struct Piece {
    prefix: Vec<Step>,
    sels: Vec<Sel>,
}

impl Piece {
    fn of(steps: Vec<Step>) -> Piece {
        let split = steps
            .iter()
            .rposition(|s| matches!(s, Step::Field(_)))
            .map_or(0, |i| i + 1);
        let sels = steps[split..]
            .iter()
            .map(|s| match s {
                Step::Index(i) => Sel::Index(*i),
                Step::Field(_) => Sel::Index(0),
            })
            .collect();
        let mut prefix = steps;
        prefix.truncate(split);
        Piece { prefix, sels }
    }

    /// Joins the next, less significant, piece when the two differ in one selector that runs
    /// on by one in its direction.
    fn joined(&self, next: &Piece) -> Option<Piece> {
        if self.prefix != next.prefix || self.sels.len() != next.sels.len() {
            return None;
        }
        let differ: Vec<usize> = (0..self.sels.len())
            .filter(|&i| self.sels[i] != next.sels[i])
            .collect();
        let [j] = differ[..] else { return None };
        let merged = match (self.sels[j], next.sels[j]) {
            (Sel::Index(x), Sel::Index(y)) if x.abs_diff(y) == 1 => Sel::Range(x, y),
            (Sel::Range(x, y), Sel::Index(z)) if z == y + (y - x).signum() => Sel::Range(x, z),
            _ => return None,
        };
        let mut out = self.clone();
        out.sels[j] = merged;
        Some(out)
    }

    fn text(&self, base: &str) -> String {
        let mut out = base.to_owned();
        for s in &self.prefix {
            match s {
                Step::Index(i) => {
                    let _ = write!(out, "[{i}]");
                }
                Step::Field(f) => {
                    out.push('.');
                    quote(f, &mut out);
                }
            }
        }
        for s in &self.sels {
            match s {
                Sel::Index(i) => {
                    let _ = write!(out, "[{i}]");
                }
                Sel::Range(a, b) => {
                    let _ = write!(out, "[{a}:{b}]");
                }
            }
        }
        out
    }
}

/// The declared dimensions of a packed leaf of `width` bits, outermost first, each as the left
/// and right bound. The declared ones are used when their sizes multiply to the width; else a
/// leaf of one bit has none and a wider one has `[width-1:0]`. `None` when the width does not
/// fit a bound, which a checked exchange never has (the widest type has 2^24 bits).
fn dims(packed: &[[i32; 2]], width: u32) -> Option<Vec<[i32; 2]>> {
    let size = |d: &[i32; 2]| u64::from(d[0].abs_diff(d[1])) + 1;
    let product = packed.iter().try_fold(1u64, |p, d| p.checked_mul(size(d)));
    Some(if !packed.is_empty() && product == Some(u64::from(width)) {
        packed.to_vec()
    } else if width > 1 {
        vec![[i32::try_from(width - 1).ok()?, 0]]
    } else {
        Vec::new()
    })
}

/// A name with the characters that the syntax of a Word IR name uses quoted by a backslash.
fn quote(name: &str, out: &mut String) {
    for c in name.chars() {
        if matches!(c, '\\' | ',' | '.' | '[' | ']') {
            out.push('\\');
        }
        out.push(c);
    }
}

impl Layouts {
    /// The Word IR name of the sequential element that holds bits `a..b` of a variable called
    /// `base` of type `ty`, most significant piece first.
    ///
    /// Returns `None` for a type that is not in the exchange or a range outside the storage.
    pub(crate) fn seq_name(
        &self,
        ex: &Exchange,
        base: &str,
        ty: u32,
        a: u32,
        b: u32,
    ) -> Option<String> {
        if a >= b || u64::from(b) > self.storage(ty)? || b - a > MAX_WIDTH {
            return None;
        }
        self.named(ex, base, ty, (u64::from(a)..u64::from(b)).rev())
    }

    /// The Word IR name of the register of a whole unpacked array of type `ty` (`Type::Array`)
    /// called `base`, as the register of array type holds it: the elements in the order of the
    /// array, element 0 first, each element with its most significant bit first. Element 0 is the
    /// left bound, at the lowest bits of the value; `sc_word::array_element_name` reads the name
    /// in this order (element `k` is the run `k`), so `logic [1:0] m [3:0]` is `m[3:0][1:0]` and
    /// `logic [1:0] m [0:3]` is `m[0:3][1:0]`. Rows that are arrays themselves keep the order of
    /// the bits of the storage inside a row.
    ///
    /// Returns `None` for a type that is not an array of the exchange or a width over the limit.
    pub(crate) fn array_seq_name(&self, ex: &Exchange, base: &str, ty: u32) -> Option<String> {
        let Type::Array { elem, left, right } = ex.types.get(usize::try_from(ty).ok()?)? else {
            return None;
        };
        let each = self.storage(*elem)?;
        let total = self.storage(ty)?;
        let count = u64::from(left.abs_diff(*right)) + 1;
        if each == 0 || total > u64::from(MAX_WIDTH) || count.checked_mul(each)? != total {
            return None;
        }
        self.named(
            ex,
            base,
            ty,
            (0..count).flat_map(move |k| (k * each..(k + 1) * each).rev()),
        )
    }

    /// The name of the bits at the storage positions `order`, listed in that order.
    fn named(
        &self,
        ex: &Exchange,
        base: &str,
        ty: u32,
        order: impl Iterator<Item = u64>,
    ) -> Option<String> {
        let mut pieces: Vec<Piece> = Vec::new();
        for p in order {
            let next = Piece::of(self.steps(ex, ty, p)?);
            match pieces.last().and_then(|last| last.joined(&next)) {
                Some(whole) => {
                    pieces.pop();
                    pieces.push(whole);
                }
                None => pieces.push(next),
            }
            // A piece that is now whole may join the one before it: the rows of a matrix.
            while pieces.len() >= 2 {
                let (Some(last), Some(prev)) = (
                    pieces.last().cloned(),
                    pieces.get(pieces.len() - 2).cloned(),
                ) else {
                    break;
                };
                let Some(whole) = prev.joined(&last) else {
                    break;
                };
                pieces.pop();
                pieces.pop();
                pieces.push(whole);
            }
        }
        // The worker quotes a backslash, a dot and a bracket in the base; a comma separates
        // the pieces of a name, so it is quoted here.
        let base = base.replace(',', "\\,");
        let texts: Vec<String> = pieces.iter().map(|p| p.text(&base)).collect();
        Some(texts.join(","))
    }

    /// The steps of the declared name of the bit at storage position `p` of a type.
    fn steps(&self, ex: &Exchange, mut ty: u32, mut p: u64) -> Option<Vec<Step>> {
        let mut out = Vec::new();
        loop {
            match ex.types.get(usize::try_from(ty).ok()?)? {
                Type::Bits { width, packed, .. } => {
                    let ds = dims(packed, *width)?;
                    let mut stride = u64::from(*width);
                    for d in &ds {
                        let size = u64::from(d[0].abs_diff(d[1])) + 1;
                        stride /= size;
                        let c = i64::try_from(p / stride % size).ok()?;
                        // The right bound is the index of position 0 of the dimension; the
                        // indexes run toward the left bound.
                        let (left, right) = (i64::from(d[0]), i64::from(d[1]));
                        out.push(Step::Index(if left >= right {
                            right + c
                        } else {
                            right - c
                        }));
                    }
                    return Some(out);
                }
                Type::Array { elem, left, right } => {
                    let each = self.storage(*elem)?;
                    let k = i64::try_from(p / each).ok()?;
                    let (left, right) = (i64::from(*left), i64::from(*right));
                    out.push(Step::Index(if right >= left { left + k } else { left - k }));
                    p %= each;
                    ty = *elem;
                }
                Type::Struct { fields } => {
                    let mut at = 0u64;
                    let mut found = None;
                    for f in fields {
                        let w = self.storage(f.ty)?;
                        if p < at + w {
                            found = Some((f, at));
                            break;
                        }
                        at += w;
                    }
                    let (f, start) = found?;
                    out.push(Step::Field(f.name.clone()));
                    p -= start;
                    ty = f.ty;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exchange::build::ExBuilder;

    /// An exchange with the types that `f` makes, and the last type that it returns.
    fn types(f: impl FnOnce(&mut ExBuilder) -> u32) -> (Exchange, u32) {
        let mut b = ExBuilder::new();
        let ty = f(&mut b);
        (b.finish(&[]), ty)
    }

    /// The names of the bits `a..b`, least significant first, as the Word IR expands them.
    fn bits(ex: &Exchange, ty: u32, a: u32, b: u32) -> (String, Vec<String>) {
        let name = Layouts::new(ex).seq_name(ex, "q", ty, a, b).unwrap();
        let expanded = sc_word::bit_names(&name, b - a)
            .unwrap_or_else(|| panic!("`{name}` does not name {} bits", b - a));
        (name, expanded)
    }

    #[test]
    fn a_part_of_a_descending_vector_is_named_by_declared_index() {
        // logic [7:0] q: the register of q[7:4] has bit 1 = q[5].
        let (ex, ty) = types(|b| b.bits_declared(8, false, true, &[[7, 0]]));
        let (name, n) = bits(&ex, ty, 4, 8);
        assert_eq!(name, "q[7:4]");
        assert_eq!(n, ["q[4]", "q[5]", "q[6]", "q[7]"]);
        assert_eq!(n[1], "q[5]");
        // The whole variable and one bit.
        assert_eq!(bits(&ex, ty, 0, 8).0, "q[7:0]");
        assert_eq!(
            bits(&ex, ty, 3, 4),
            ("q[3]".to_owned(), vec!["q[3]".to_owned()])
        );
    }

    #[test]
    fn an_ascending_vector_counts_from_the_right() {
        // logic [0:7] q: q[7] is bit 0 and q[0] is bit 7.
        let (ex, ty) = types(|b| b.bits_declared(8, false, true, &[[0, 7]]));
        let (name, n) = bits(&ex, ty, 0, 4);
        assert_eq!(name, "q[4:7]");
        assert_eq!(n, ["q[7]", "q[6]", "q[5]", "q[4]"]);
        let (name, n) = bits(&ex, ty, 4, 8);
        assert_eq!(name, "q[0:3]");
        assert_eq!(n[0], "q[3]");
        assert_eq!(n[3], "q[0]");
    }

    #[test]
    fn a_vector_with_a_lower_bound_above_zero() {
        // logic [11:4] q: position 1 is q[5]; the part at positions 0..4 is q[7:4].
        let (ex, ty) = types(|b| b.bits_declared(8, false, true, &[[11, 4]]));
        let (name, n) = bits(&ex, ty, 0, 4);
        assert_eq!(name, "q[7:4]");
        assert_eq!(n[1], "q[5]");
        let (name, n) = bits(&ex, ty, 0, 8);
        assert_eq!(name, "q[11:4]");
        assert_eq!(n[7], "q[11]");
        // A negative lower bound.
        let (ex, ty) = types(|b| b.bits_declared(4, false, true, &[[1, -2]]));
        assert_eq!(bits(&ex, ty, 0, 4).1, ["q[-2]", "q[-1]", "q[0]", "q[1]"]);
    }

    #[test]
    fn a_two_dimensional_packed_variable_names_row_then_bit() {
        // logic [3:0][7:0] q: position 13 is q[1][5].
        let (ex, ty) = types(|b| b.bits_declared(32, false, true, &[[3, 0], [7, 0]]));
        let (name, n) = bits(&ex, ty, 0, 32);
        assert_eq!(name, "q[3:0][7:0]");
        assert_eq!(n[13], "q[1][5]");
        assert_eq!(n[31], "q[3][7]");
        // A part inside one row.
        let (name, n) = bits(&ex, ty, 10, 14);
        assert_eq!(name, "q[1][5:2]");
        assert_eq!(n[0], "q[1][2]");
        // A part across a row boundary is two pieces.
        let (name, n) = bits(&ex, ty, 6, 10);
        assert_eq!(name, "q[1][1:0],q[0][7:6]");
        assert_eq!(n[0], "q[0][6]");
        assert_eq!(n[3], "q[1][1]");
        // Whole rows.
        assert_eq!(bits(&ex, ty, 8, 24).0, "q[2:1][7:0]");
        // Mixed directions: logic [0:1][7:0].
        let (ex, ty) = types(|b| b.bits_declared(16, false, true, &[[0, 1], [7, 0]]));
        let (name, n) = bits(&ex, ty, 0, 16);
        assert_eq!(name, "q[0:1][7:0]");
        assert_eq!(n[0], "q[1][0]");
        assert_eq!(n[15], "q[0][7]");
    }

    #[test]
    fn an_unpacked_array_element_names_the_element_then_the_bit() {
        // logic [7:0] q[0:3]: element 3 is at positions 24..32.
        let (ex, ty) = types(|b| {
            let e = b.bits_declared(8, false, true, &[[7, 0]]);
            b.array(e, 0, 3)
        });
        let (name, n) = bits(&ex, ty, 24, 32);
        assert_eq!(name, "q[3][7:0]");
        assert_eq!(n[5], "q[3][5]");
        assert_eq!(bits(&ex, ty, 29, 30).0, "q[3][5]");
        assert_eq!(bits(&ex, ty, 0, 32).0, "q[3:0][7:0]");
        // A descending unpacked range [3:0]: the left element is at the lowest bits.
        let (ex, ty) = types(|b| {
            let e = b.bits_declared(8, false, true, &[[7, 0]]);
            b.array(e, 3, 0)
        });
        assert_eq!(bits(&ex, ty, 0, 8).0, "q[3][7:0]");
        assert_eq!(bits(&ex, ty, 24, 32).0, "q[0][7:0]");
        assert_eq!(bits(&ex, ty, 0, 32).0, "q[0:3][7:0]");
        // An array of one-bit scalars.
        let (ex, ty) = types(|b| {
            let e = b.bits(1, false, true);
            b.array(e, 0, 3)
        });
        let (name, n) = bits(&ex, ty, 0, 4);
        assert_eq!(name, "q[3:0]");
        assert_eq!(n, ["q[0]", "q[1]", "q[2]", "q[3]"]);
    }

    /// The name of the register of the array type `ty` and, for each element `k` of the array
    /// (element 0 is the left bound), the name that `sc_word::array_element_name` gives the
    /// register of that element.
    fn array_names(ex: &Exchange, ty: u32, n: u32, w: u32) -> (String, Vec<String>) {
        let name = Layouts::new(ex).array_seq_name(ex, "m", ty).unwrap();
        assert_eq!(sc_word::bit_count(&name), Some(u64::from(n * w)), "{name}");
        let each = (0..n)
            .map(|k| sc_word::array_element_name(&name, n, w, k).unwrap())
            .collect();
        (name, each)
    }

    /// The register of an array names the elements in the order of the array, so the register of
    /// element `k` (bits `k * w` of the value, the left bound at the lowest bits) is named by the
    /// index that the declaration gives element `k`.
    #[test]
    fn the_register_of_an_array_names_the_element_k_by_its_declared_index() {
        let elem = |b: &mut ExBuilder| b.bits_declared(2, false, true, &[[1, 0]]);
        // Descending [3:0]: element 0 is m[3].
        let (ex, ty) = types(|b| {
            let e = elem(b);
            b.array(e, 3, 0)
        });
        let (name, each) = array_names(&ex, ty, 4, 2);
        assert_eq!(name, "m[3:0][1:0]");
        assert_eq!(each, ["m[3][1:0]", "m[2][1:0]", "m[1][1:0]", "m[0][1:0]"]);
        // Ascending [0:3]: element 0 is m[0].
        let (ex, ty) = types(|b| {
            let e = elem(b);
            b.array(e, 0, 3)
        });
        let (name, each) = array_names(&ex, ty, 4, 2);
        assert_eq!(name, "m[0:3][1:0]");
        assert_eq!(each, ["m[0][1:0]", "m[1][1:0]", "m[2][1:0]", "m[3][1:0]"]);
        // Offset [6:1]: element 0 is m[6], the last is m[1].
        let (ex, ty) = types(|b| {
            let e = elem(b);
            b.array(e, 6, 1)
        });
        let (name, each) = array_names(&ex, ty, 6, 2);
        assert_eq!(name, "m[6:1][1:0]");
        assert_eq!(each[0], "m[6][1:0]");
        assert_eq!(each[5], "m[1][1:0]");
        // Ascending offset [1:6].
        let (ex, ty) = types(|b| {
            let e = elem(b);
            b.array(e, 1, 6)
        });
        let (_, each) = array_names(&ex, ty, 6, 2);
        assert_eq!(each[0], "m[1][1:0]");
        assert_eq!(each[5], "m[6][1:0]");
        // The bits of an element are in the order of its own declaration: [0:1] is not mirrored.
        let (ex, ty) = types(|b| {
            let e = b.bits_declared(2, false, true, &[[0, 1]]);
            b.array(e, 3, 0)
        });
        let (name, each) = array_names(&ex, ty, 4, 2);
        assert_eq!(name, "m[3:0][0:1]");
        assert_eq!(each[0], "m[3][0:1]");
    }

    /// Two unpacked dimensions of mixed direction: the outer dimension is the order of the
    /// elements of the register and is the only one that the name reorders. The inner one is
    /// inside a row, where the name lists the bits of the storage, most significant first, so
    /// the row of `[0:2]` (left bound at the lowest bits) reads `[2:0]`.
    #[test]
    fn two_unpacked_dimensions_reorder_only_the_outer_one() {
        // logic [1:0] m [3:0][0:2]
        let (ex, ty) = types(|b| {
            let e = b.bits_declared(2, false, true, &[[1, 0]]);
            let row = b.array(e, 0, 2);
            b.array(row, 3, 0)
        });
        let (name, each) = array_names(&ex, ty, 4, 6);
        assert_eq!(name, "m[3:0][2:0][1:0]");
        assert_eq!(each[0], "m[3][2:0][1:0]");
        assert_eq!(each[3], "m[0][2:0][1:0]");
        // The storage of m[3][0] is the lowest two bits of the value.
        let l = Layouts::new(&ex);
        assert_eq!(l.seq_name(&ex, "m", ty, 0, 2).unwrap(), "m[3][0][1:0]");
        assert_eq!(l.seq_name(&ex, "m", ty, 6, 8).unwrap(), "m[2][0][1:0]");
        // logic [1:0] m [0:1][3:0]
        let (ex, ty) = types(|b| {
            let e = b.bits_declared(2, false, true, &[[1, 0]]);
            let row = b.array(e, 3, 0);
            b.array(row, 0, 1)
        });
        let (name, each) = array_names(&ex, ty, 2, 8);
        assert_eq!(name, "m[0:1][0:3][1:0]");
        assert_eq!(each, ["m[0][0:3][1:0]", "m[1][0:3][1:0]"]);
    }

    /// A packed array is no array register of this name: the bits keep their order.
    #[test]
    fn a_packed_array_has_no_array_name() {
        let (ex, ty) = types(|b| b.bits_declared(8, false, true, &[[3, 0], [1, 0]]));
        assert_eq!(Layouts::new(&ex).array_seq_name(&ex, "m", ty), None);
        assert_eq!(
            Layouts::new(&ex).seq_name(&ex, "m", ty, 0, 8).unwrap(),
            "m[3:0][1:0]"
        );
    }

    #[test]
    fn struct_members_and_types_without_a_declared_range() {
        let (ex, ty) = types(|b| {
            let a = b.bits_declared(4, false, true, &[[3, 0]]);
            let c = b.bits(1, false, true);
            b.struct_type(&[("f", a), ("g", c)])
        });
        // f is the lowest member.
        assert_eq!(bits(&ex, ty, 0, 4).0, "q.f[3:0]");
        assert_eq!(
            bits(&ex, ty, 4, 5),
            ("q.g".to_owned(), vec!["q.g".to_owned()])
        );
        let (name, n) = bits(&ex, ty, 2, 5);
        assert_eq!(name, "q.g,q.f[3:2]");
        assert_eq!(n[0], "q.f[2]");
        assert_eq!(n[2], "q.g");
        // An int has no declared range: it is [31:0]; a scalar has no index at all.
        let (ex, ty) = types(|b| b.bits(32, true, false));
        assert_eq!(bits(&ex, ty, 0, 32).0, "q[31:0]");
        let (ex, ty) = types(|b| b.bits(1, false, true));
        assert_eq!(bits(&ex, ty, 0, 1).0, "q");
        // Dimensions that do not multiply to the width are not used.
        let (ex, ty) = types(|b| b.bits_declared(12, false, true, &[[3, 0]]));
        assert_eq!(bits(&ex, ty, 0, 12).0, "q[11:0]");
        // A range outside the storage is refused.
        let l = Layouts::new(&ex);
        assert_eq!(l.seq_name(&ex, "q", ty, 0, 13), None);
        assert_eq!(l.seq_name(&ex, "q", ty, 3, 3), None);
    }

    #[test]
    fn identifiers_with_syntax_characters_are_quoted() {
        let (ex, ty) = types(|b| {
            let a = b.bits_declared(4, false, true, &[[3, 0]]);
            b.struct_type(&[("f,g.h[1]", a), ("k", a)])
        });
        let l = Layouts::new(&ex);
        // A comma in the variable name; the worker has quoted the dot and the brackets.
        let name = l.seq_name(&ex, "a,b\\.c\\[2\\]", ty, 0, 4).unwrap();
        assert_eq!(name, "a\\,b\\.c\\[2\\].f\\,g\\.h\\[1\\][3:0]");
        let n = sc_word::bit_names(&name, 4).unwrap();
        assert_eq!(n[0], "a\\,b\\.c\\[2\\].f\\,g\\.h\\[1\\][0]");
        // A name of two pieces keeps its comma, the escaped comma does not split.
        let name = l.seq_name(&ex, "x", ty, 2, 6).unwrap();
        assert_eq!(name, "x.k[1:0],x.f\\,g\\.h\\[1\\][3:2]");
        assert_eq!(sc_word::bit_count(&name), Some(4));
        // A scalar with escaped brackets is not a vector.
        let (ex, ty) = types(|b| b.bits(1, false, true));
        let name = Layouts::new(&ex)
            .seq_name(&ex, "foo\\[3\\]", ty, 0, 1)
            .unwrap();
        assert_eq!(sc_word::bit_names(&name, 1).unwrap(), ["foo\\[3\\]"]);
    }
}
