//! Diagnostic codes shared across command crates and `sc-app`.

use craft_api::diag::{Code, CodeInfo};

/// `--set` argument is not `name=value`.
pub const SET_FORM: Code = Code::error("APP0202");
/// Knob value cannot be parsed or has an unsupported TOML type.
pub const KNOB_VALUE: Code = Code::error("APP0203");
/// The timer of the served view is in use by another request.
pub const SERVED_TIMER_BUSY: Code = Code::error("APP1412");
/// A design query was asked for something outside what it accepts.
pub const INSPECT_INVALID: Code = Code::error("APP1415");
/// A design query was asked for an object that does not exist.
pub const INSPECT_NOT_FOUND: Code = Code::error("APP1416");
/// A reference by name matches two objects.
pub const INSPECT_AMBIGUOUS: Code = Code::error("APP1418");

/// Descriptions of every code owned by `craft-cmd-base`.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: SET_FORM,
        summary: "`--set` argument is malformed",
        explanation: "A `--set` argument must have the form `name=value`. It has no `=`, or the name before the `=` is empty. Fix the argument. Severity: error.",
    },
    CodeInfo {
        code: KNOB_VALUE,
        summary: "knob value cannot be parsed",
        explanation: "The value of a knob is a TOML date or time, an array with an entry that is not a string, a non-finite float (nan, inf), or a table with values that are not strings. Knob values are booleans, integers, finite floats, strings, a table of strings for a map knob, or an array of strings for a list knob. The message names the knob. Severity: error.",
    },
    CodeInfo {
        code: SERVED_TIMER_BUSY,
        summary: "the timer of the served view is in use",
        explanation: "A command that reads the timer of a served view found the timer taken by another request. The timer is shared by the requests of the view and used by one at a time; the server answers `429`. Ask again. Severity: error.",
    },
    CodeInfo {
        code: INSPECT_INVALID,
        summary: "a design query is asked for something it does not accept",
        explanation: "A design query (`design.find` or `design.object`) got a page size of zero or above the limit, a cursor past the last row or one that is not a reference, a cursor or `count` with a fuzzy search, a fuzzy search without a name, an empty or too long name pattern, a name pattern whose automaton would be too large or is not valid, a box with a corner out of order, a reference that is not `kind:name`, an object given in more than one way, or a part (`connections`, `pins`, `children`, `shapes`) that does not apply to the kind of the object. The message names the parameter. Ask for something inside the limit; a request above a limit is refused, never clamped. Severity: error.",
    },
    CodeInfo {
        code: INSPECT_AMBIGUOUS,
        summary: "a name matches two objects",
        explanation: "The whole name of a lookup (`design.object` by reference, or `design.find` with a name that has no wildcard) belongs to two objects of the same kind: a name stored whole in the top module (a flat design stores `a/b/c` as one name) equals the path of instance names and the local name of another object. Ask for the object by `kind` and `id`, which `design.find` gives for each; a pattern lists both. Severity: error.",
    },
    CodeInfo {
        code: INSPECT_NOT_FOUND,
        summary: "a design query is asked for an object that does not exist",
        explanation: "The row of a module, instance, net, pin or port that a design query was asked for is not live: it is past the last row, deleted, or in a module that is deleted. Search for the object again. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn base_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            let s = c.code.as_str();
            assert!(s.starts_with("APP"), "{s}");
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
            assert!(c.explanation.contains("Severity: "), "{s}");
        }
        assert_eq!(CODES.len(), 6);
    }
}
