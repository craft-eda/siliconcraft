//! Building the name of a run of bits from the declared name of each bit.
//!
//! A frontend knows the declaration of a variable and says for each bit the steps to it, an
//! index or a member ([`NameStep`]); [`name_of_bits`] joins the steps of consecutive bits to the
//! ranges of one name, in the form that [`super::bit_names`] reads.

use std::fmt::Write as _;

use super::Sel;

/// One step of the declared name of a bit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NameStep {
    /// An index of a packed or unpacked dimension.
    Index(i64),
    /// A member of a struct, not quoted.
    Field(String),
}

/// A part of the name: the steps up to the last member, then selectors.
#[derive(Clone, Debug)]
struct Piece {
    prefix: Vec<NameStep>,
    sels: Vec<Sel>,
}

impl Piece {
    fn of(steps: Vec<NameStep>) -> Piece {
        let split = steps
            .iter()
            .rposition(|s| matches!(s, NameStep::Field(_)))
            .map_or(0, |i| i + 1);
        let sels = steps[split..]
            .iter()
            .map(|s| match s {
                NameStep::Index(i) => Sel::Index(*i),
                NameStep::Field(_) => Sel::Index(0),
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
                NameStep::Index(i) => {
                    let _ = write!(out, "[{i}]");
                }
                NameStep::Field(f) => {
                    out.push('.');
                    quote_name(f, &mut out);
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

/// Appends `name` with the characters that the syntax of a Word IR name uses quoted by a
/// backslash.
pub fn quote_name(name: &str, out: &mut String) {
    for c in name.chars() {
        if matches!(c, '\\' | ',' | '.' | '[' | ']') {
            out.push('\\');
        }
        out.push(c);
    }
}

/// Appends the indexes of the bit at position `p` of a packed value of `width` bits, whose
/// declared dimensions are `packed`, outermost first, each as the left and right bound. The
/// declared ones are used when their sizes multiply to the width; else a value of one bit has
/// none and a wider one has `[width-1:0]`.
///
/// `None` when an index does not fit an `i64`.
#[must_use]
pub fn packed_steps(
    packed: &[(i64, i64)],
    width: u32,
    p: u64,
    out: &mut Vec<NameStep>,
) -> Option<()> {
    let size = |d: &(i64, i64)| d.0.abs_diff(d.1).checked_add(1);
    let product = packed.iter().try_fold(1u64, |n, d| n.checked_mul(size(d)?));
    let whole = [(i64::from(width) - 1, 0)];
    let dims: &[(i64, i64)] = if !packed.is_empty() && product == Some(u64::from(width)) {
        packed
    } else if width > 1 {
        &whole
    } else {
        &[]
    };
    let mut stride = u64::from(width);
    for d in dims {
        let size = size(d)?;
        stride /= size;
        let c = i64::try_from(p / stride % size).ok()?;
        // The right bound is the index of position 0 of the dimension; the indexes run toward
        // the left bound.
        let (left, right) = *d;
        out.push(NameStep::Index(if left >= right {
            right.checked_add(c)?
        } else {
            right.checked_sub(c)?
        }));
    }
    Some(())
}

/// The name of the bits of the variable `base` that `bits` lists, most significant first, each
/// by the steps of its declared name. The characters of the name syntax in `base` are quoted
/// already, all but a comma.
///
/// `None` when an item of `bits` is `None`.
#[must_use]
pub fn name_of_bits(
    base: &str,
    bits: impl IntoIterator<Item = Option<Vec<NameStep>>>,
) -> Option<String> {
    let mut pieces: Vec<Piece> = Vec::new();
    for steps in bits {
        let next = Piece::of(steps?);
        match pieces.last().and_then(|last| last.joined(&next)) {
            Some(whole) => {
                pieces.pop();
                pieces.push(whole);
            }
            None => pieces.push(next),
        }
        // A piece that is now whole may join the one before it: the rows of a matrix.
        while let [.., prev, last] = &pieces[..] {
            let Some(whole) = prev.joined(last) else {
                break;
            };
            pieces.truncate(pieces.len() - 2);
            pieces.push(whole);
        }
    }
    let base = base.replace(',', "\\,");
    let texts: Vec<String> = pieces.iter().map(|p| p.text(&base)).collect();
    Some(texts.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bit_names;

    /// The steps of the bits `a..b` of `m[1:0].f[0:3]`, most significant first.
    fn bits(a: u64, b: u64) -> impl Iterator<Item = Option<Vec<NameStep>>> {
        (a..b).rev().map(|p| {
            let row = i64::try_from(p / 4).ok()?;
            let mut out = vec![NameStep::Index(row), NameStep::Field("f,g".to_owned())];
            packed_steps(&[(0, 3)], 4, p % 4, &mut out)?;
            Some(out)
        })
    }

    #[test]
    fn a_name_reads_back_as_the_steps_of_its_bits() {
        let name = name_of_bits("a,b", bits(2, 7)).unwrap_or_default();
        assert_eq!(name, "a\\,b[1].f\\,g[1:3],a\\,b[0].f\\,g[0:1]");
        let names = bit_names(&name, 5).unwrap_or_default();
        assert_eq!(names[0], "a\\,b[0].f\\,g[1]");
        assert_eq!(names[4], "a\\,b[1].f\\,g[1]");
    }

    #[test]
    fn a_bit_without_steps_gives_no_name() {
        assert_eq!(name_of_bits("q", [Some(Vec::new()), None]), None);
        assert_eq!(name_of_bits("q", [Some(Vec::new())]).as_deref(), Some("q"));
    }

    #[test]
    fn dimensions_that_do_not_give_the_width_are_not_used() {
        let mut out = Vec::new();
        assert_eq!(packed_steps(&[(3, 0)], 12, 11, &mut out), Some(()));
        assert_eq!(out, [NameStep::Index(11)]);
        // Bounds that no `i64` range spans have no size.
        out.clear();
        assert_eq!(
            packed_steps(&[(i64::MIN, i64::MAX)], 2, 1, &mut out),
            Some(())
        );
        assert_eq!(out, [NameStep::Index(1)]);
    }
}
