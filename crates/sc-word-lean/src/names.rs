//! Lean identifiers for the names of a design.

use std::collections::BTreeSet;

/// Words that Lean reads as syntax. A name that is one gets a trailing `_`.
const RESERVED: &[&str] = &[
    "abbrev",
    "alias",
    "and",
    "at",
    "attribute",
    "axiom",
    "by",
    "calc",
    "class",
    "def",
    "deriving",
    "do",
    "else",
    "end",
    "example",
    "export",
    "extends",
    "fun",
    "have",
    "if",
    "import",
    "in",
    "inductive",
    "infix",
    "instance",
    "let",
    "local",
    "macro",
    "match",
    "mutual",
    "namespace",
    "not",
    "notation",
    "open",
    "or",
    "partial",
    "private",
    "protected",
    "section",
    "show",
    "structure",
    "syntax",
    "termination_by",
    "then",
    "theorem",
    "universe",
    "unsafe",
    "variable",
    "where",
    "with",
    "from",
    "fst",
    "snd",
    "mk",
    "rec",
    "ScWord",
    "BitVec",
    "Nat",
    "Prod",
    "Inputs",
    "State",
    "Free",
    "Outputs",
    "step",
];

/// A Lean identifier for `text`: letters, digits and `_` stay, every run of other characters
/// becomes one `_`, a trailing `_` after a changed run is dropped, a leading digit gets `_`.
pub(crate) fn sanitize(text: &str) -> String {
    let mut out = String::new();
    let mut pending = false;
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            if pending && !out.is_empty() {
                out.push('_');
            }
            pending = false;
            out.push(c);
        } else {
            pending = true;
        }
    }
    if out.is_empty() {
        out.push('x');
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    if RESERVED.contains(&out.as_str()) {
        out.push('_');
    }
    out
}

/// A pool of names that hands out each name once: a repeat gets `_2`, `_3`, ...
#[derive(Default)]
pub(crate) struct Pool(BTreeSet<String>);

impl Pool {
    pub(crate) fn take(&mut self, text: &str) -> String {
        let base = sanitize(text);
        let mut name = base.clone();
        let mut k = 2u32;
        while !self.0.insert(name.clone()) {
            name = format!("{base}_{k}");
            k += 1;
        }
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_lean_identifiers_and_unique() {
        assert_eq!(sanitize("q[7:0]"), "q_7_0");
        assert_eq!(sanitize("a.b,c"), "a_b_c");
        assert_eq!(sanitize("9x"), "_9x");
        assert_eq!(sanitize("end"), "end_");
        assert_eq!(sanitize("[]"), "x");
        let mut p = Pool::default();
        assert_eq!(p.take("a b"), "a_b");
        assert_eq!(p.take("a-b"), "a_b_2");
        assert_eq!(p.take("a_b_2"), "a_b_2_2");
    }
}
