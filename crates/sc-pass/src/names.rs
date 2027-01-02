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
    "mark_array_reads",
    "ff_extract",
    "width_reduce",
    "gvn",
    "canonicalize",
    "resource_share",
    "mux_restructure",
    "prefix_recognize",
    // The array ops: memories into registers of array type, those into element registers, then the reads.
    "memory_share",
    "memory_map",
    "retype_array_reg",
    "flatten_array_reg",
    "sroa",
    "split_hold_runs",
    "expand_array_get",
    "expand_shiftx",
    "predecode",
    "refine_undef",
    "csa_merge",
    "expand_mul",
    "legalize_booth",
    // The Word IR to the Bit IR.
    "lower",
    // The Bit IR, structural: the constants that every instance ties at a port moved into the
    // module, then every instance copied into the top, with a buffer on each hierarchy pin that
    // a constraint names.
    "port_constants",
    "inline",
    // The Bit IR, sequential. `legalize_dff` puts into the data the register controls that no
    // usable flop carries.
    "legalize_dff",
    "seq_constprop",
    "scorr",
    "dce",
    // The Bit IR, combinational (the ports of the ABC passes).
    "strash",
    // The arithmetic regions with a constant operand end, so the passes that follow optimise
    // their gates with the logic around them (run by `relax_area`).
    "dissolve_adders",
    // A choice within the Bit IR: every XOR row as three AND rows, the form the whole-body
    // passes that follow see.
    "expand_xor",
    "balance",
    "rewrite",
    "refactor",
    "resub",
    "fraig",
    "dc2",
    // The area cover by cuts and the fast extraction of common divisors (`fx` of SIS and ABC).
    "fx",
    // The generalised select transform on the roots with a negative slack in a trial map.
    "late_cofactor",
    // The area forms (adders with a constant operand end, the script runs again with the
    // don't-care step of `fx`) where a trial map shows slack.
    "relax_area",
    "choices",
    // Clock gating, the Bit IR to the netlist, and the netlist.
    "clock_gating",
    "tree_arrival",
    "datapath",
    "techmap",
    "uniquify",
    "scan",
    "remap_timing",
    "insert_ties",
    // The netlist, placed.
    "repair_design",
    "restructure_timing",
    "repair_setup",
    "logical_trees",
    "buffer_trial",
    "buffer_trees",
    "remove_buffers",
    "rebuffer",
    "repair_hold",
    "recover_buffers",
    "recover_area",
    "size_setup",
    "size_band",
    "size_joint",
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
