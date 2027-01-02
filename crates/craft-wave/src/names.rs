//! Names of a waveform file.
//!
//! Two forms of a full hierarchical name are given for every bit:
//!
//! - the file form: the scope names and the variable name as the file spells them, joined with
//!   `.` (the divider of VCD and FST), and the bit index of a vector appended as `[i]`;
//! - the normalised form: every segment with the leading `\` of a Verilog escaped identifier
//!   removed, joined with `/`; a `/` or `\` that is part of a segment is written `\/` or `\\`.
//!
//! The bus bit of a name is a trailing `[digits]`. It is reported with the base name (without
//! the bit), so a matcher can compare it with the bus bit of another format.

/// Appends the normalised form of one segment `seg` (a scope or variable name as the file
/// spells it) to `out`, with `/` before it when `out` is not empty.
pub fn push_segment(out: &mut String, seg: &str) {
    craft_core::hier_name::push_join(out);
    let seg = seg.strip_prefix('\\').unwrap_or(seg);
    for c in seg.chars() {
        if craft_core::hier_name::is_sep(c) || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
}

/// A bus bit at the end of a name, as `sc-saif` reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BusBit {
    /// The name without the bit; the leading `\` of an escaped identifier is removed.
    pub base: String,
    /// The bit index.
    pub index: u32,
    /// True when the name is a Verilog escaped identifier (it starts with `\`), so the
    /// brackets are part of the identifier, like `a\[3\]` in SAIF.
    pub escaped: bool,
}

/// The bus bit at the end of `name`: the part before it and the index, as
/// [`craft_core::names::split_padded_bus_bit`] reads it (an index may be padded with zeros).
/// `a[3]` gives `("a", 3)`; `a[x]`, `a[]`, `a[3]b`, `a[-1]`, `[3]` and an index above
/// `i32::MAX` do not have one.
#[must_use]
pub(crate) fn split_bus_bit(name: &str) -> Option<(&str, u32)> {
    let (base, index) = craft_core::names::split_padded_bus_bit(name, ('[', ']'))?;
    Some((base, u32::try_from(index).ok()?))
}

/// A variable name without its trailing index and the index, when the index is `[i]` or
/// `[msb:lsb]` of the width of the variable. An escaped identifier (a leading `\`) keeps its
/// brackets as part of the name.
pub(crate) fn split_index(name: &str, width: u32) -> (&str, Option<(i64, i64)>) {
    if name.starts_with('\\') {
        return (name, None);
    }
    let Some(head) = name.strip_suffix(']') else {
        return (name, None);
    };
    let Some(open) = head.rfind('[') else {
        return (name, None);
    };
    let inner = &head[open + 1..];
    let parsed = match inner.split_once(':') {
        Some((a, b)) => a.parse::<i64>().ok().zip(b.parse::<i64>().ok()),
        None => inner.parse::<i64>().ok().map(|a| (a, a)),
    };
    match parsed {
        Some((msb, lsb)) if u64::from(width) == msb.abs_diff(lsb).saturating_add(1) => {
            let base = head[..open].trim_end_matches(' ');
            if base.is_empty() {
                (name, None)
            } else {
                (base, Some((msb, lsb)))
            }
        }
        _ => (name, None),
    }
}

/// The bus bit at the end of the variable name `name` as the file spells it (with the leading
/// `\` of an escaped identifier). The base is in the spelling of the normalised form.
#[must_use]
pub fn bus_bit(name: &str) -> Option<BusBit> {
    let escaped = name.starts_with('\\');
    let mut norm = String::new();
    push_segment(&mut norm, name);
    let (base, index) = split_bus_bit(&norm)?;
    Some(BusBit {
        base: base.to_owned(),
        index,
        escaped,
    })
}

/// The normalised form of the variable name `name` as the file spells it.
#[must_use]
pub fn normalised(name: &str) -> String {
    let mut s = String::new();
    push_segment(&mut s, name);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_forms() {
        let mut s = String::new();
        push_segment(&mut s, "top");
        push_segment(&mut s, "\\esc[1]");
        push_segment(&mut s, "a/b");
        push_segment(&mut s, "c\\d");
        assert_eq!(s, "top/esc[1]/a\\/b/c\\\\d");
    }

    #[test]
    fn bus_bits() {
        assert_eq!(split_bus_bit("a[3]"), Some(("a", 3)));
        assert_eq!(split_bus_bit("a[x]"), None);
        assert_eq!(split_bus_bit("a[]"), None);
        assert_eq!(split_bus_bit("a[3]b"), None);
        assert_eq!(split_bus_bit("a[-1]"), None);
        assert_eq!(split_bus_bit("a[2147483648]"), None);
        assert_eq!(split_bus_bit("a[2147483647]"), Some(("a", i32::MAX as u32)));
        assert_eq!(split_bus_bit("[3]"), None);
        assert_eq!(split_bus_bit("a[03]"), Some(("a", 3)));
    }

    #[test]
    fn an_index_is_split_off_when_it_matches_the_width() {
        assert_eq!(split_index("cnt[3:0]", 4), ("cnt", Some((3, 0))));
        assert_eq!(split_index("cnt [0:3]", 4), ("cnt", Some((0, 3))));
        assert_eq!(split_index("q[5]", 1), ("q", Some((5, 5))));
        // The width does not match, the name is an escaped identifier, or no name is left.
        assert_eq!(split_index("cnt[3:0]", 8), ("cnt[3:0]", None));
        assert_eq!(split_index("\\q[5]", 1), ("\\q[5]", None));
        assert_eq!(split_index("[5]", 1), ("[5]", None));
        assert_eq!(split_index("mem[3][0]", 1), ("mem[3]", Some((0, 0))));
        assert_eq!(split_index("a[x]", 1), ("a[x]", None));
    }
}
