//! The bit names of a register, latch or clock gate.
//!
//! The name of a sequential op lists the declared name of each of its bits, as a reader of the
//! RTL writes them. It is one or more pieces joined by `,`, the most significant piece first,
//! like the parts of a concatenation. A piece is a prefix and then selectors: `[i]` is one
//! index and `[i:j]` runs from `i` for the most significant bit to `j` for the least,
//! stepping by one in the direction of the declaration. A piece with several ranges runs the
//! last one fastest, so `m[3:0][7:0]` lists `m[3][7]`, `m[3][6]` down to `m[0][0]`. A bit with
//! no selector is the prefix itself, `q`.
//!
//! A backslash in a name quotes the next character, so an identifier that holds a comma, a
//! bracket or a dot cannot be taken for the syntax of the name: `a\,b[3:0]` is one piece with
//! the prefix `a\,b`, and `\[1\]` is a scalar called `[1]`. The prefix is copied to the name
//! of each bit as it is, backslashes included, so two different identifiers never give the
//! same bit name.
//!
//! Examples: `q[7:4]` names `q[7]`, `q[6]`, `q[5]` and `q[4]`; for `logic [0:7] q`, `q[0:3]`
//! names `q[0]` to `q[3]`; `s.f[3:0],s.g` names five bits.
//!
//! [`bit_count`] checks a name and counts its bits without building them, [`bit_names`] lists
//! them, [`element_name`] names a run of them, and [`overlap`] finds two names of one module
//! that share a bit. [`name_of_bits`] builds a name from the declared name of each bit.

mod build;

use std::collections::BTreeMap;
use std::fmt::Write as _;

pub use build::{NameStep, name_of_bits, packed_steps, quote_name};

/// A selector of a piece.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Sel {
    Index(i64),
    Range(i64, i64),
}

impl Sel {
    fn len(self) -> u64 {
        match self {
            Sel::Index(_) => 1,
            Sel::Range(a, b) => a.abs_diff(b).saturating_add(1),
        }
    }

    /// The `k`-th index of the selector, the most significant first. `k` is below `len`.
    fn at(self, k: u64) -> i64 {
        match self {
            Sel::Index(i) => i,
            Sel::Range(a, b) => {
                // `k` is below the distance of the bounds, which fits `i64` when the bounds do
                // and are at most `i64::MAX` apart; a wider range is refused by the counts.
                let k = i64::try_from(k).unwrap_or(i64::MAX);
                if a >= b {
                    a.saturating_sub(k)
                } else {
                    a.saturating_add(k)
                }
            }
        }
    }

    /// The least and the greatest index.
    fn span(self) -> (i64, i64) {
        match self {
            Sel::Index(i) => (i, i),
            Sel::Range(a, b) => (a.min(b), a.max(b)),
        }
    }
}

fn parse_sel(text: &str) -> Option<Sel> {
    let num = |t: &str| {
        let digits = t.strip_prefix('-').unwrap_or(t);
        (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
            .then(|| t.parse::<i64>().ok())
            .flatten()
    };
    match text.split_once(':') {
        Some((a, b)) => Some(Sel::Range(num(a)?, num(b)?)),
        None => Some(Sel::Index(num(text)?)),
    }
}

/// Whether the byte at `i` is quoted: an odd number of backslashes come right before it.
fn quoted(s: &[u8], i: usize) -> bool {
    s[..i].iter().rev().take_while(|b| **b == b'\\').count() % 2 == 1
}

/// A piece of a name: the prefix and the selectors, left to right.
struct Piece<'a> {
    prefix: &'a str,
    sels: Vec<Sel>,
}

/// Splits a piece into its prefix and its trailing selectors.
fn split_piece(piece: &str) -> Piece<'_> {
    let bytes = piece.as_bytes();
    let mut end = piece.len();
    let mut sels = Vec::new();
    while end > 0 && bytes[end - 1] == b']' && !quoted(bytes, end - 1) {
        let Some(open) = (0..end - 1)
            .rev()
            .find(|&i| bytes[i] == b'[' && !quoted(bytes, i))
        else {
            break;
        };
        let Some(sel) = parse_sel(&piece[open + 1..end - 1]) else {
            break;
        };
        sels.push(sel);
        end = open;
    }
    sels.reverse();
    Piece {
        prefix: &piece[..end],
        sels,
    }
}

/// The pieces of a name, or `None` for an empty name or an empty prefix.
fn pieces(name: &str) -> Option<Vec<Piece<'_>>> {
    let bytes = name.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    for i in 0..=bytes.len() {
        if i == bytes.len() || (bytes[i] == b',' && !quoted(bytes, i)) {
            let p = split_piece(&name[start..i]);
            if p.prefix.is_empty() {
                return None;
            }
            out.push(p);
            start = i + 1;
        }
    }
    Some(out)
}

/// The number of bits that `name` names, or `None` when it is not a name. Nothing is built.
#[must_use]
pub fn bit_count(name: &str) -> Option<u64> {
    let mut total = 0u64;
    for p in pieces(name)? {
        let mut n = 1u64;
        for s in &p.sels {
            n = n.checked_mul(s.len())?;
        }
        total = total.checked_add(n)?;
    }
    Some(total)
}

/// The name of each bit of a sequential op of `width` bits, least significant bit first, or
/// `None` when `name` does not name exactly `width` bits.
///
/// The count is checked before any list is built, so a name never makes this allocate more
/// than `width` names.
#[must_use]
pub fn bit_names(name: &str, width: u32) -> Option<Vec<String>> {
    if width == 0 || bit_count(name)? != u64::from(width) {
        return None;
    }
    let mut out = Vec::with_capacity(width as usize);
    for p in pieces(name)? {
        let n: u64 = p.sels.iter().map(|s| s.len()).product();
        for k in 0..n {
            // The last selector runs fastest.
            let mut rem = k;
            let mut idx = vec![0u64; p.sels.len()];
            for (i, s) in p.sels.iter().enumerate().rev() {
                idx[i] = rem % s.len();
                rem /= s.len();
            }
            let mut label = p.prefix.to_owned();
            for (s, i) in p.sels.iter().zip(&idx) {
                let _ = write!(label, "[{}]", s.at(*i));
            }
            out.push(label);
        }
    }
    out.reverse();
    Some(out)
}

/// The index ranges, by position in each dimension, of the boxes that cover the positions
/// `[a, b)` of a row-major enumeration over `dims` (the last dimension fastest), in order. A
/// box is one `(first, last)` pair of positions per dimension. `a < b <= product(dims)`.
#[allow(
    clippy::many_single_char_names,
    reason = "a and b bound the run, r the rows, x and y the sub-run"
)]
fn boxes(dims: &[u64], a: u64, b: u64) -> Vec<Vec<(u64, u64)>> {
    let Some((&first, rest)) = dims.split_first() else {
        return vec![Vec::new()];
    };
    if rest.is_empty() {
        return vec![vec![(a, b - 1)]];
    }
    let stride: u64 = rest.iter().product();
    let (ra, rb) = (a / stride, (b - 1) / stride);
    debug_assert!(rb < first);
    let row = |r0: u64, r1: u64, sub: Option<(u64, u64)>| -> Vec<Vec<(u64, u64)>> {
        match sub {
            Some((x, y)) => boxes(rest, x, y)
                .into_iter()
                .map(|mut v| {
                    v.insert(0, (r0, r1));
                    v
                })
                .collect(),
            None => vec![
                std::iter::once((r0, r1))
                    .chain(rest.iter().map(|d| (0, d - 1)))
                    .collect(),
            ],
        }
    };
    if ra == rb {
        let whole = a.is_multiple_of(stride) && b.is_multiple_of(stride);
        return row(
            ra,
            ra,
            (!whole).then_some((a % stride, (b - 1) % stride + 1)),
        );
    }
    let mut out = Vec::new();
    let head_full = a.is_multiple_of(stride);
    let tail_full = b.is_multiple_of(stride);
    if !head_full {
        out.extend(row(ra, ra, Some((a % stride, stride))));
    }
    let (m0, m1) = (
        if head_full { ra } else { ra + 1 },
        if tail_full { rb } else { rb - 1 },
    );
    if m0 <= m1 {
        out.extend(row(m0, m1, None));
    }
    if !tail_full {
        out.extend(row(rb, rb, Some((0, b - rb * stride))));
    }
    out
}

/// The name of the `width` bits from bit `lo` (least significant bit first) of the bits that
/// `name` names, or `None` when `name` is not a name or the run is empty or reaches past its
/// bits. The result names exactly those bits, in the same order: `bit_names` of the result is
/// the run of `bit_names` of `name`. A run that does not fit in one selector is several
/// pieces, the most significant first. This is the name of the register that holds one
/// element of an array register named `name`: for `m[3:0][7:0]`, `lo = 16` and `width = 8` give
/// `m[2][7:0]`.
#[must_use]
#[allow(
    clippy::many_single_char_names,
    reason = "a and b bound the run in the order of the pieces, x and y cut it per piece"
)]
pub fn element_name(name: &str, lo: u32, width: u32) -> Option<String> {
    let total = bit_count(name)?;
    let (lo, width) = (u64::from(lo), u64::from(width));
    if width == 0 || lo.checked_add(width)? > total {
        return None;
    }
    // The run in the order of the pieces, the most significant bit first.
    let (a, b) = (total - lo - width, total - lo);
    let mut out: Vec<String> = Vec::new();
    let mut start = 0u64;
    for p in pieces(name)? {
        let dims: Vec<u64> = p.sels.iter().map(|s| s.len()).collect();
        let n: u64 = dims.iter().product();
        let (x, y) = (a.max(start), b.min(start + n));
        if x < y {
            for bx in boxes(&dims, x - start, y - start) {
                let mut piece = p.prefix.to_owned();
                for (s, (k0, k1)) in p.sels.iter().zip(bx) {
                    let (i0, i1) = (s.at(k0), s.at(k1));
                    let _ = if k0 == k1 {
                        write!(piece, "[{i0}]")
                    } else {
                        write!(piece, "[{i0}:{i1}]")
                    };
                }
                out.push(piece);
            }
        }
        start += n;
    }
    Some(out.join(","))
}

/// The name of element `k` of the array register `name` of `n` elements of `w` bits. Element 0
/// is in the low bits of the value but is the first (most significant) run of the name
/// (`m[0:3][1:0]` names element 0 `m[0][1:0]`), so the run of element `k` starts `(n - 1 - k) * w`
/// bits above the low end of the name. `None` when `k >= n` or the name has no such run.
#[must_use]
pub fn array_element_name(name: &str, n: u32, w: u32, k: u32) -> Option<String> {
    if k >= n {
        return None;
    }
    element_name(name, (n - 1 - k) * w, w)
}

/// The name of the array register that holds the bits of the flat register `name` as elements
/// of `w` bits: the names of the elements `0, 1, ...` of the flat register (element `k` is its
/// bits from `k * w`), element 0 first, joined as the pieces of one name. The inverse of
/// [`array_element_name`]: `array_element_name(&array_name_of_flat(name, w), n, w, k)` is
/// `element_name(name, k * w, w)`. `None` when `w` does not divide the bits of the name.
#[must_use]
pub fn array_name_of_flat(name: &str, w: u32) -> Option<String> {
    let total = u32::try_from(bit_count(name)?).ok()?;
    if w == 0 || total % w != 0 {
        return None;
    }
    let mut parts = Vec::with_capacity((total / w) as usize);
    for k in 0..total / w {
        parts.push(element_name(name, k * w, w)?);
    }
    Some(parts.join(","))
}

/// The name of the array register of `rows * slots` elements of `w` bits that an array register of
/// `rows` rows of `slots * w` bits is made when each row is read as `slots` elements: the
/// names of the slots of each row (`element_name` of the name of the row at the bits of the slot,
/// slot 0 the lowest bits),
/// row after row, joined as the pieces of one name. Element `r * slots + s` of the result is
/// slot `s` of row `r`, and its name is the name of that slot in the register before. `None`
/// when a name is missing (the name does not name all the bits).
#[must_use]
pub fn slot_array_name(name: &str, rows: u32, slots: u32, w: u32) -> Option<String> {
    let row_bits = slots.checked_mul(w)?;
    let mut parts = Vec::with_capacity((rows as usize).saturating_mul(slots as usize));
    for r in 0..rows {
        let row = array_element_name(name, rows, row_bits, r)?;
        for s in 0..slots {
            parts.push(element_name(&row, s.checked_mul(w)?, w)?);
        }
    }
    Some(parts.join(","))
}

/// The boxes of the names with one prefix and one number of selectors.
#[derive(Default)]
struct Bucket {
    /// Sorted by the first index range.
    boxes: Vec<(Vec<(i64, i64)>, u32)>,
    /// The longest first index range added.
    widest: i64,
}

/// The names of the sequential ops of one module, to find two that share a bit.
///
/// A piece is a box of index ranges. The cost of an insert is the number of boxes with the same
/// prefix and number of selectors whose first range starts within the longest first range,
/// never the number of bits.
#[derive(Default)]
pub struct Overlaps<'a> {
    buckets: BTreeMap<(&'a str, usize), Bucket>,
}

impl<'a> Overlaps<'a> {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        Overlaps::default()
    }

    /// Adds the name of `owner`. Returns the owner of an earlier name that shares a bit with
    /// it, or `None`. A name that is not valid adds nothing and returns `None`.
    pub fn add(&mut self, name: &'a str, owner: u32) -> Option<u32> {
        let pieces = pieces(name)?;
        let mut clash = None;
        for p in &pieces {
            let spans: Vec<(i64, i64)> = p.sels.iter().map(|s| s.span()).collect();
            let bucket = self.buckets.entry((p.prefix, p.sels.len())).or_default();
            let (lo, hi) = spans.first().copied().unwrap_or((0, 0));
            // The boxes with `first.lo <= hi` come first; one that overlaps starts no earlier
            // than `lo - widest`.
            let end = bucket
                .boxes
                .partition_point(|(b, _)| b.first().map_or(0, |f| f.0) <= hi);
            let floor = lo.saturating_sub(bucket.widest);
            if clash.is_none() {
                clash = bucket.boxes[..end]
                    .iter()
                    .rev()
                    .take_while(|(b, _)| b.first().map_or(0, |f| f.0) >= floor)
                    .find(|(b, _)| b.iter().zip(&spans).all(|(x, y)| x.0 <= y.1 && y.0 <= x.1))
                    .map(|(_, o)| *o);
            }
            bucket.widest = bucket.widest.max(hi.saturating_sub(lo));
            let at = bucket
                .boxes
                .partition_point(|(b, _)| b.first().map_or(0, |f| f.0) <= lo);
            bucket.boxes.insert(at, (spans, owner));
        }
        clash
    }
}

/// Whether two names of one module share a bit. For many names use [`Overlaps`].
#[must_use]
pub fn overlap(a: &str, b: &str) -> bool {
    let mut set = Overlaps::new();
    set.add(a, 0);
    set.add(b, 1).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(name: &str, width: u32) -> Vec<String> {
        bit_names(name, width).unwrap()
    }

    #[test]
    fn element_zero_of_an_array_name_is_its_first_run() {
        assert_eq!(
            array_element_name("m[0:3][1:0]", 4, 2, 0).as_deref(),
            Some("m[0][1:0]")
        );
        assert_eq!(
            array_element_name("m[0:3][1:0]", 4, 2, 3).as_deref(),
            Some("m[3][1:0]")
        );
        assert_eq!(array_element_name("m[0:3][1:0]", 4, 2, 4), None);
    }

    #[test]
    fn a_slot_keeps_the_names_of_its_bits_when_a_table_is_flattened() {
        // Every bit of the flat array has the name that the same bit of the table had, for the
        // orders of the rows and of the slots in both directions.
        for name in [
            "m[0:3][0:1][3:0]",
            "m[3:0][1:0][3:0]",
            "m[0:3][1:0][0:3]",
            "m[3:0][0:1][0:3]",
        ] {
            let flat = slot_array_name(name, 4, 2, 4).unwrap();
            for k in 0..8u32 {
                // The names that the split of the row register gave the bits of the slot.
                let row = array_element_name(name, 4, 8, k / 2).unwrap();
                let at = ((k % 2) * 4) as usize;
                let want = names(&row, 8)[at..at + 4].to_vec();
                let element = array_element_name(&flat, 8, 4, k).unwrap();
                assert_eq!(names(&element, 4), want, "{name} -> {flat}, {k}");
            }
        }
        assert_eq!(slot_array_name("m[0:3][0:1]", 4, 2, 4), None);
    }

    #[test]
    fn the_name_of_a_flat_register_as_an_array_names_every_bit_as_before() {
        let all = [
            "q[7:0]",
            "q[0:7]",
            "m[3:0][7:0]",
            "m[0:3][0:7]",
            "a,b[2:0],c[0:3]",
            "m[1][7:6],m[0][1:0]",
        ];
        for name in all {
            let total = u32::try_from(bit_count(name).unwrap()).unwrap();
            let flat = names(name, total);
            for w in 1..=total {
                let Some(array) = array_name_of_flat(name, w) else {
                    assert!(!total.is_multiple_of(w), "{name} {w}");
                    continue;
                };
                let n = total / w;
                // The array has the bits of the flat register: element `k` is named as the
                // bits `k * w ..` of the flat name, and the value bit `i` keeps its name.
                let mut by_value_bit = Vec::new();
                for k in 0..n {
                    let e = array_element_name(&array, n, w, k).unwrap();
                    assert_eq!(
                        Some(e.clone()),
                        element_name(name, k * w, w),
                        "{name} {w} {k}"
                    );
                    by_value_bit.extend(names(&e, w));
                }
                assert_eq!(by_value_bit, flat, "{name} {w}");
            }
        }
        assert_eq!(array_name_of_flat("q[7:0]", 3), None);
        assert_eq!(array_name_of_flat("q[7:0]", 0), None);
        assert_eq!(
            array_name_of_flat("q[7:0]", 2).as_deref(),
            Some("q[1:0],q[3:2],q[5:4],q[7:6]")
        );
    }

    #[test]
    fn an_element_name_names_the_run_it_was_cut_from() {
        let all = [
            "m[3:0][7:0]",
            "m[0:3][0:7]",
            "q[7:0]",
            "q",
            "a,b[2:0],c[0:3]",
            "m[1][7:6],m[0][1:0]",
        ];
        for name in all {
            let total = u32::try_from(bit_count(name).unwrap()).unwrap();
            let whole = names(name, total);
            for lo in 0..total {
                for w in 1..=(total - lo) {
                    let e = element_name(name, lo, w)
                        .unwrap_or_else(|| panic!("{name} lo {lo} width {w}"));
                    assert_eq!(
                        names(&e, w),
                        whole[lo as usize..(lo + w) as usize],
                        "{name} lo {lo} width {w} gave {e}"
                    );
                }
            }
        }
    }

    #[test]
    fn an_element_of_an_array_name_is_one_selector_per_row() {
        assert_eq!(
            element_name("mem[0:15][7:0]", 0, 8).unwrap(),
            "mem[15][7:0]"
        );
        assert_eq!(
            element_name("mem[0:15][7:0]", 8, 8).unwrap(),
            "mem[14][7:0]"
        );
        assert_eq!(element_name("m[3:0][7:0]", 16, 8).unwrap(), "m[2][7:0]");
        assert_eq!(element_name("q", 0, 1).unwrap(), "q");
        // A run over a row boundary is two pieces, the upper one first.
        assert_eq!(
            element_name("m[3:0][7:0]", 4, 8).unwrap(),
            "m[1][3:0],m[0][7:4]"
        );
        // Whole rows are one selector.
        assert_eq!(element_name("m[3:0][7:0]", 8, 16).unwrap(), "m[2:1][7:0]");
    }

    #[test]
    fn an_element_name_refuses_what_is_no_run() {
        assert_eq!(element_name("m[3:0][7:0]", 0, 0), None);
        assert_eq!(element_name("m[3:0][7:0]", 30, 3), None);
        assert_eq!(element_name("m[3:0][7:0]", u32::MAX, 2), None);
        assert_eq!(element_name("", 0, 1), None);
    }

    #[test]
    fn a_part_of_a_descending_range_names_its_declared_indexes() {
        // logic [7:0] q, the part q[7:4]: bit 1 of the register is q[5].
        assert_eq!(names("q[7:4]", 4), ["q[4]", "q[5]", "q[6]", "q[7]"]);
        // logic [11:4] q, the part q[7:4].
        assert_eq!(names("q[7:4]", 4)[1], "q[5]");
        assert_eq!(names("q[11:4]", 8)[0], "q[4]");
        assert_eq!(names("q[11:4]", 8)[7], "q[11]");
    }

    #[test]
    fn an_ascending_range_has_its_least_significant_bit_on_the_right() {
        // logic [0:7] q: q[7] is bit 0. The part q[0:3] is the four upper bits.
        assert_eq!(names("q[0:3]", 4), ["q[3]", "q[2]", "q[1]", "q[0]"]);
        assert_eq!(names("q[4:7]", 4), ["q[7]", "q[6]", "q[5]", "q[4]"]);
    }

    #[test]
    fn two_dimensions_list_the_last_range_fastest() {
        let n = names("m[3:0][7:0]", 32);
        assert_eq!(n[0], "m[0][0]");
        assert_eq!(n[7], "m[0][7]");
        assert_eq!(n[8], "m[1][0]");
        assert_eq!(n[31], "m[3][7]");
        // A row of an unpacked array of vectors: mem[3][5] is row 3, bit 5.
        assert_eq!(names("mem[3][5]", 1), ["mem[3][5]"]);
        assert_eq!(names("mem[3][5:4]", 2), ["mem[3][4]", "mem[3][5]"]);
    }

    #[test]
    fn pieces_run_from_the_most_significant_down() {
        assert_eq!(names("s.f[1:0],s.g", 3), ["s.g", "s.f[0]", "s.f[1]"]);
        assert_eq!(names("m[1][7:6],m[0][1:0]", 4)[0], "m[0][0]");
        assert_eq!(names("m[1][7:6],m[0][1:0]", 4)[3], "m[1][7]");
    }

    #[test]
    fn a_scalar_is_its_own_name_and_a_generate_index_is_part_of_the_prefix() {
        assert_eq!(names("q", 1), ["q"]);
        assert_eq!(names("g[1].cnt.c", 1), ["g[1].cnt.c"]);
        assert_eq!(names("g[1].c[2:1]", 2), ["g[1].c[1]", "g[1].c[2]"]);
    }

    #[test]
    fn escaped_characters_are_not_syntax() {
        // An escaped comma does not split a piece, and the bit names keep the backslash.
        assert_eq!(names("a\\,b[1:0]", 2), ["a\\,b[0]", "a\\,b[1]"]);
        assert_eq!(bit_count("a\\,b,c"), Some(2));
        assert_eq!(bit_count("a,b,c"), Some(3));
        // Escaped brackets are part of the identifier, not a selector.
        assert_eq!(names("foo\\[3\\]", 1), ["foo\\[3\\]"]);
        assert_eq!(
            names("foo\\[3\\][1:0]", 2),
            ["foo\\[3\\][0]", "foo\\[3\\][1]"]
        );
        assert_eq!(bit_count("foo\\[3\\]"), Some(1));
        // An escaped dot, and an escaped backslash before a real selector.
        assert_eq!(names("a\\.b[1]", 1), ["a\\.b[1]"]);
        assert_eq!(names("a\\\\[1:0]", 2), ["a\\\\[0]", "a\\\\[1]"]);
        assert_eq!(names("a\\\\,b", 2), ["b", "a\\\\"]);
        // The escape of the closing bracket decides: `\]` is not the end of a selector.
        assert_eq!(names("a[1\\]", 1), ["a[1\\]"]);
        // A trailing backslash that quotes nothing is part of the prefix.
        assert_eq!(names("a\\", 1), ["a\\"]);
    }

    #[test]
    fn a_name_that_does_not_fit_the_width_is_refused() {
        assert_eq!(bit_names("q[7:4]", 5), None);
        assert_eq!(bit_names("q[7:4]", 3), None);
        assert_eq!(bit_names("q", 2), None);
        assert_eq!(bit_names("", 1), None);
        assert_eq!(bit_names("[3]", 1), None);
        assert_eq!(bit_names("q[7:4],", 4), None);
        // A huge range is refused without building a list.
        assert_eq!(bit_names("q[2147483647:-2147483647]", 8), None);
        assert_eq!(
            bit_names("q[9223372036854775807:-9223372036854775807]", 8),
            None
        );
        assert_eq!(
            bit_count("q[9223372036854775807:-9223372036854775807][9:0]"),
            None
        );
    }

    #[test]
    fn counting_agrees_with_listing() {
        for (name, width) in [
            ("q[7:4]", 4),
            ("m[3:0][7:0]", 32),
            ("s.f[1:0],s.g", 3),
            ("q", 1),
            ("a\\,b[2:0],c", 4),
        ] {
            assert_eq!(bit_count(name), Some(u64::from(width)), "{name}");
            assert_eq!(names(name, width).len(), width as usize, "{name}");
        }
        // A 2^24-bit name is counted at once.
        assert_eq!(bit_count("q[16777215:0]"), Some(1 << 24));
    }

    #[test]
    fn names_that_share_a_bit_overlap() {
        assert!(overlap("q[7:4]", "q[5:2]"));
        assert!(overlap("q[3:0]", "q[3]"));
        assert!(overlap("q", "q"));
        assert!(overlap("m[3:0][7:0]", "m[2][0]"));
        assert!(overlap("a,b", "b"));
        assert!(overlap("q[0:3]", "q[2:7]"));
        assert!(!overlap("q[7:4]", "q[3:0]"));
        assert!(!overlap("q[3]", "q[2]"));
        assert!(!overlap("m[3:2][7:0]", "m[1:0][7:0]"));
        assert!(!overlap("m[3][7:4]", "m[3][3:0]"));
        assert!(!overlap("q[3:0]", "r[3:0]"));
        // Escaped characters make different identifiers.
        assert!(!overlap("a\\[3\\]", "a[3]"));
        assert!(!overlap("a\\,b", "a"));
        // A set finds the earlier owner.
        let mut set = Overlaps::new();
        assert_eq!(set.add("q[7:4]", 10), None);
        assert_eq!(set.add("q[3:0]", 11), None);
        assert_eq!(set.add("r", 12), None);
        assert_eq!(set.add("q[4:3]", 13), Some(10));
        assert_eq!(set.add("not a name[", 14), None);
    }
}
