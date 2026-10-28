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
//! Examples: `q[7:4]` names `q[7]`, `q[6]`, `q[5]` and `q[4]`; for `logic [0:7] q`, `q[0:3]`
//! names `q[0]` to `q[3]`; `s.f[3:0],s.g` names five bits.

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

    /// The `k`-th index of the selector, the most significant first.
    fn at(self, k: u64) -> i64 {
        match self {
            Sel::Index(i) => i,
            Sel::Range(a, b) => {
                let k = i64::try_from(k).unwrap_or(0);
                if a >= b { a - k } else { a + k }
            }
        }
    }
}

/// The text of a selector list.
#[must_use]
pub fn selectors_text(sels: &[(i64, Option<i64>)]) -> String {
    let mut out = String::new();
    for (a, b) in sels {
        match b {
            Some(b) => out.push_str(&format!("[{a}:{b}]")),
            None => out.push_str(&format!("[{a}]")),
        }
    }
    out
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

/// Splits a piece into its prefix and its trailing selectors, left to right.
fn split_piece(piece: &str) -> (&str, Vec<Sel>) {
    let mut rest = piece;
    let mut sels = Vec::new();
    while rest.ends_with(']') {
        let Some(open) = rest.rfind('[') else { break };
        let Some(sel) = parse_sel(&rest[open + 1..rest.len() - 1]) else {
            break;
        };
        sels.push(sel);
        rest = &rest[..open];
    }
    sels.reverse();
    (rest, sels)
}

/// The name of each bit of a sequential op of `width` bits, least significant bit first, or
/// `None` when `name` does not name exactly `width` bits.
///
/// The count is checked before any list is built, so a name never makes this allocate more
/// than `width` names.
#[must_use]
pub fn bit_names(name: &str, width: u32) -> Option<Vec<String>> {
    if name.is_empty() || width == 0 {
        return None;
    }
    let pieces: Vec<(&str, Vec<Sel>)> = name.split(',').map(split_piece).collect();
    let mut total = 0u64;
    for (prefix, sels) in &pieces {
        if prefix.is_empty() {
            return None;
        }
        let mut n = 1u64;
        for s in sels {
            n = n.checked_mul(s.len())?;
            if n > u64::from(width) {
                return None;
            }
        }
        total += n;
        if total > u64::from(width) {
            return None;
        }
    }
    if total != u64::from(width) {
        return None;
    }
    let mut out = Vec::with_capacity(width as usize);
    for (prefix, sels) in &pieces {
        let n: u64 = sels.iter().map(|s| s.len()).product();
        for k in 0..n {
            // The last selector runs fastest.
            let mut rem = k;
            let mut idx = vec![0u64; sels.len()];
            for (i, s) in sels.iter().enumerate().rev() {
                idx[i] = rem % s.len();
                rem /= s.len();
            }
            let mut label = (*prefix).to_owned();
            for (s, i) in sels.iter().zip(&idx) {
                label.push_str(&format!("[{}]", s.at(*i)));
            }
            out.push(label);
        }
    }
    out.reverse();
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(name: &str, width: u32) -> Vec<String> {
        bit_names(name, width).unwrap()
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
    }

    #[test]
    fn selectors_text_writes_the_form_that_parses() {
        let text = format!("m{}", selectors_text(&[(3, Some(0)), (7, None)]));
        assert_eq!(text, "m[3:0][7]");
        assert_eq!(names(&text, 4)[0], "m[0][7]");
    }
}
