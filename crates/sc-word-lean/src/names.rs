//! Lean identifiers for the names of a design.
//!
//! One scheme, no list of keywords: a name of the design is cut to the characters `A-Za-z0-9_`
//! and is always written in the quotes `«name»`, in which every such text is one identifier
//! (a keyword, a token such as `Type` or `this`, a generated name such as `step`). Three kinds
//! of name stay apart by their form:
//!
//! - the names of the design (modules, ports, registers) have no `'`;
//! - the locals of a function (`v'3`, `n'3`, `a'3`, `o'3`, `m'3`) have a `'`, so no module or
//!   field is one of them;
//! - a callee is written `_root_.«name».Inputs`, which a local of the same text cannot shadow.
//!
//! The names that a `structure` makes for itself are taken in the pool of the fields, so no
//! field is called `mk` or `rec`.

use std::collections::BTreeSet;

/// The names that a `structure` command declares next to its fields.
const STRUCTURE_NAMES: &[&str] = &[
    "mk",
    "rec",
    "recOn",
    "casesOn",
    "noConfusion",
    "noConfusionType",
    "below",
    "ibelow",
    "brecOn",
    "binductionOn",
    "ctorIdx",
    "toCtorIdx",
    "ctorElim",
    "ctorElimType",
    "sizeOf_spec",
    "injEq",
    "inj",
    "eta",
];

/// A Lean identifier for `text`: letters, digits and `_` stay, every run of other characters
/// becomes one `_`, a leading digit gets `_`, an empty text is `x`. No `'` and no `.` is left,
/// so the result is one identifier in quotes.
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
    out
}

/// `name` as one quoted identifier.
pub(crate) fn quote(name: &str) -> String {
    format!("«{name}»")
}

/// A pool of names that hands out each name once: a repeat gets `_2`, `_3`, ...
#[derive(Default)]
pub(crate) struct Pool(BTreeSet<String>);

impl Pool {
    /// A pool for the fields of a structure: the names of the `structure` command are taken.
    pub(crate) fn fields() -> Pool {
        Pool(STRUCTURE_NAMES.iter().map(|s| (*s).to_owned()).collect())
    }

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
        assert_eq!(sanitize("end"), "end");
        assert_eq!(sanitize("[]"), "x");
        assert_eq!(sanitize("a'b"), "a_b");
        assert_eq!(quote("for"), "«for»");
        let mut p = Pool::default();
        assert_eq!(p.take("a b"), "a_b");
        assert_eq!(p.take("a-b"), "a_b_2");
        assert_eq!(p.take("a_b_2"), "a_b_2_2");
    }

    #[test]
    fn a_field_is_never_a_name_of_the_structure_command() {
        let mut p = Pool::fields();
        assert_eq!(p.take("mk"), "mk_2");
        assert_eq!(p.take("recOn"), "recOn_2");
        assert_eq!(p.take("q"), "q");
    }
}
