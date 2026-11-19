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
    if !out.is_empty() {
        out.push('/');
    }
    let seg = seg.strip_prefix('\\').unwrap_or(seg);
    for c in seg.chars() {
        if c == '/' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
}

/// The bus bit at the end of `name`: the part before it and the index. `a[3]` gives
/// `("a", 3)`; `a[x]`, `a[]`, `a[3]b`, `a[-1]` and an index above `i64::MAX` do not have one.
#[must_use]
pub fn bus_bit(name: &str) -> Option<(&str, i64)> {
    let head = name.strip_suffix(']')?;
    let open = head.rfind('[')?;
    let digits = &head[open + 1..];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let index = digits.parse::<i64>().ok()?;
    Some((&head[..open], index))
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
        assert_eq!(bus_bit("a[3]"), Some(("a", 3)));
        assert_eq!(bus_bit("a[x]"), None);
        assert_eq!(bus_bit("a[]"), None);
        assert_eq!(bus_bit("a[3]b"), None);
        assert_eq!(bus_bit("a[-1]"), None);
        assert_eq!(bus_bit("a[99999999999999999999]"), None);
        assert_eq!(bus_bit("[3]"), Some(("", 3)));
    }
}
