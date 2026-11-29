//! The one table of pass names.
//!
//! Every pass has a short, established name: the term the literature, LLVM, ABC or Yosys use
//! for the technique. The id is lower snake case in US spelling, and the Rust type of the pass
//! is the `UpperCamelCase` form of the id. A pass that runs through the runner is in this table;
//! a name that is planned or reserved for a port is in it too, so one place keeps the names
//! consistent.

/// The pass names, in the order the default flow runs them.
pub const PASS_NAMES: &[&str] = &[
    // The Word IR.
    "ff_extract",
    "width_reduce",
    "gvn",
    "canonicalize",
    "resource_share",
    "mux_restructure",
    "csa_merge",
    "prefix_recognize",
    // The Bit IR, sequential.
    "seq_constprop",
    "scorr",
    "dce",
    // The Bit IR, combinational (the ports of the ABC passes).
    "strash",
    "balance",
    "rewrite",
    "refactor",
    "resub",
    "fraig",
    "choices",
    // Clock gating and the netlist.
    "clock_gating",
    "techmap",
];

/// British spellings that no pass name, knob or identifier may contain.
pub const BANNED_SPELLINGS: &[&str] = &[
    "canonicalis",
    "normalis",
    "optimis",
    "analys",
    "behaviour",
    "colour",
    "initialis",
    "serialis",
    "specialis",
    "minimis",
    "maximis",
    "utilis",
    "neighbour",
    "centre",
];

/// The knobs that a pass rename moved: `(old, new)`. Setting the old name is a diagnostic that
/// names the new one. The rows go away when no flow file uses the old names.
pub const RENAMED_KNOBS: &[(&str, &str)] = &[
    ("synth.hold_constants", "synth.seq_constprop"),
    ("synth.seq_sweep", "synth.scorr"),
    ("synth.word.canonicalise", "synth.word.canonicalize"),
    ("synth.word.value_numbering", "synth.word.gvn"),
    ("synth.word.share_exclusive", "synth.word.resource_share"),
    ("synth.word.narrow", "synth.word.width_reduce"),
    ("synth.self_check", "run.self_check"),
];

/// The ids that a rename moved, of passes and of commands: `(old, new)`. A flow or a pipeline
/// that names the old id gets a hint with the new one.
pub const RENAMED_IDS: &[(&str, &str)] = &[
    ("rtl.read", "read"),
    ("synth.elaborate", "elaborate"),
    ("synth.clock_gate", "synth.clock_gating"),
    ("canonicalise", "canonicalize"),
    ("narrow", "width_reduce"),
    ("value_numbering", "gvn"),
    ("share_exclusive", "resource_share"),
    ("remove_unread", "dce"),
    ("take_controls", "ff_extract"),
    ("hold_constants", "seq_constprop"),
    ("seq_sweep", "scorr"),
    ("clock_gate", "clock_gating"),
];

/// The text that tells the new id of the pass or command `id` if it was renamed, else empty.
#[must_use]
pub fn renamed_hint(id: &str) -> String {
    RENAMED_IDS
        .iter()
        .find(|(old, _)| *old == id)
        .map_or_else(String::new, |(_, new)| format!(" (renamed to `{new}`)"))
}

/// The namespaces that a pass rename moved: `(old, new)`; a knob below the old namespace moves
/// below the new one.
pub const RENAMED_NAMESPACES: &[(&str, &str)] = &[("synth.clock_gate", "synth.clock_gating")];

/// The new name of the knob `name` if it was renamed.
#[must_use]
pub fn renamed_knob(name: &str) -> Option<String> {
    for (old, new) in RENAMED_KNOBS {
        if name == *old {
            return Some((*new).to_owned());
        }
    }
    for (old, new) in RENAMED_NAMESPACES {
        if let Some(rest) = name.strip_prefix(old)
            && rest.starts_with('.')
        {
            return Some(format!("{new}{rest}"));
        }
    }
    None
}

/// The `UpperCamelCase` form of a snake case id: the Rust type name of the pass.
#[must_use]
pub fn camel(id: &str) -> String {
    id.split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next().map_or_else(String::new, |f| {
                f.to_uppercase().chain(c).collect::<String>()
            })
        })
        .collect()
}

/// True when `id` is lower snake case: lower case letters and digits in words joined by single
/// `_`, the first character a letter.
#[must_use]
pub fn is_snake(id: &str) -> bool {
    !id.is_empty()
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && !id.ends_with('_')
        && !id.contains("__")
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// The banned spelling that `text` contains, if any.
#[must_use]
pub fn banned_spelling(text: &str) -> Option<&'static str> {
    BANNED_SPELLINGS.iter().copied().find(|b| text.contains(b))
}

/// True when `id` is in the table.
#[must_use]
pub fn is_pass_name(id: &str) -> bool {
    PASS_NAMES.contains(&id)
}
