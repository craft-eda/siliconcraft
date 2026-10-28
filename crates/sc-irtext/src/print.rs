//! Helpers of the printers: strings, constants, values, regions and attributes.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use sc_db::Design;

/// Writes `s` as a quoted string: `"`, `\` and newline as `\"`, `\\` and `\n`, other control
/// bytes as `\xHH`, other characters as they are.
pub fn quote(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A constant in lower-case hex without leading zeros. `words` are little endian.
#[must_use]
pub fn hex(words: &[u32]) -> String {
    let Some(top) = words.iter().rposition(|w| *w != 0) else {
        return "0x0".to_owned();
    };
    let mut s = format!("0x{:x}", words[top]);
    for w in words[..top].iter().rev() {
        let _ = write!(s, "{w:08x}");
    }
    s
}

/// The little-endian words of the hex digits `hex` (no `0x`).
#[must_use]
pub fn hex_words(hex: &str) -> Vec<u32> {
    let b = hex.as_bytes();
    let mut words = Vec::with_capacity(b.len().div_ceil(8));
    let mut end = b.len();
    while end > 0 {
        let start = end.saturating_sub(8);
        let w = hex
            .get(start..end)
            .and_then(|s| u32::from_str_radix(s, 16).ok())
            .unwrap_or(0);
        words.push(w);
        end = start;
    }
    words
}

/// Writes the value `%n`.
pub fn value(n: u32, out: &mut String) {
    let _ = write!(out, "%{n}");
}

/// Writes the region tag `#k`, preceded by a space.
pub fn region_tag(k: usize, out: &mut String) {
    let _ = write!(out, " #{k}");
}

/// Writes ` loc "file" start..end`.
pub fn loc(file: &str, start: u32, end: u32, out: &mut String) {
    out.push_str(" loc ");
    quote(file, out);
    let _ = write!(out, " {start}..{end}");
}

/// The name of the datapath region `r` of `design`, empty for an ID outside the table.
#[must_use]
pub fn region_name(design: &Design, r: u32) -> &str {
    use sc_core::names::NameLookup;
    if r < design.dp_regions.len() {
        let id = *design.dp_regions.name.get(r);
        if id.raw() < design.names.len() {
            return design.name(id);
        }
    }
    ""
}

/// The print numbers of the regions that a text uses: `#0`, `#1`, ... in region ID order.
#[must_use]
pub fn region_numbers(used: &BTreeSet<u32>) -> BTreeMap<u32, usize> {
    used.iter().enumerate().map(|(k, r)| (*r, k)).collect()
}

/// Writes the `dp_region #k "name"` lines.
pub fn region_lines(regions: &BTreeMap<u32, usize>, design: &Design, out: &mut String) {
    for (r, k) in regions {
        let _ = write!(out, "dp_region #{k} ");
        quote(region_name(design, *r), out);
        out.push('\n');
    }
}
